//! Coordinate catalog requests from the listener, model picker and API clients.
use super::*;
use tokio::sync::{watch, Mutex as AsyncMutex};

struct Refresh {
    // One writer per edition. The list identifies which callers can share its result.
    accounts: AsyncMutex<Vec<String>>,
    next: watch::Sender<Instant>,
}

impl Refresh {
    fn new() -> Self {
        Self {
            accounts: AsyncMutex::new(Vec::new()),
            next: watch::Sender::new(Instant::now()),
        }
    }

    async fn run(
        &self,
        cache: &Mutex<HashMap<Edition, CachedModels>>,
        edition: Edition,
        accounts: &[String],
        fetch: impl std::future::Future<Output = Result<EditionModels, String>>,
    ) -> Result<EditionModels, String> {
        let observed = self.next.subscribe();
        let mut last_accounts = self.accounts.lock().await;
        if observed.has_changed().unwrap_or(false) && last_accounts.as_slice() == accounts {
            // Another request finished while we waited. Share failures too, so a
            // burst of callers cannot turn one outage into serial network retries.
            return cache
                .lock()
                .ok()
                .and_then(|cache| {
                    cache
                        .get(&edition)
                        .filter(|entry| entry.routing_valid && entry.accounts == accounts)
                        .map(|entry| entry.data.clone())
                })
                .ok_or_else(|| "本次模型目录刷新失败".to_owned());
        }

        let result = fetch.await;
        let now = Instant::now();
        if let Ok(mut cache) = cache.lock() {
            record_catalog_refresh(&mut cache, edition, accounts, &result, now);
        }
        accounts.clone_into(&mut last_accounts);
        let delay = if result.is_ok() {
            MODEL_CATALOG_REFRESH_INTERVAL
        } else {
            MODEL_CATALOG_RETRY_INTERVAL
        };
        self.next.send_replace(now + delay);
        result
    }

    // A manual or client refresh also changes the next background deadline.
    async fn wait(&self) {
        let mut updates = self.next.subscribe();
        loop {
            let deadline = *updates.borrow_and_update();
            tokio::select! {
                biased;
                _ = updates.changed() => {},
                _ = tokio::time::sleep_until(deadline.into()) => return,
            }
        }
    }
}

fn coordinator(edition: Edition) -> &'static Refresh {
    static DOMESTIC: OnceLock<Refresh> = OnceLock::new();
    static INTERNATIONAL: OnceLock<Refresh> = OnceLock::new();
    match edition {
        Edition::Domestic => DOMESTIC.get_or_init(Refresh::new),
        Edition::International => INTERNATIONAL.get_or_init(Refresh::new),
    }
}

pub(super) async fn refresh(cfg: &ProxyConfig, edition: Edition) -> Result<EditionModels, String> {
    coordinator(edition)
        .run(
            model_cache(),
            edition,
            &cfg.endpoint(edition).accounts,
            fetch_edition_models_uncached(cfg, edition),
        )
        .await
}

pub(super) async fn maintain_model_catalog(cfg: &ProxyConfig, edition: Edition) {
    loop {
        if refresh(cfg, edition).await.is_err() {
            eprintln!("[反代] {}模型目录刷新失败，10 分钟后重试", edition.label());
        }
        coordinator(edition).wait().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Edition::Domestic;

    fn catalog(id: &str) -> EditionModels {
        EditionModels {
            ids: vec![id.to_string()],
            meta: HashMap::new(),
            source: "test".into(),
            source_url: String::new(),
        }
    }

    #[tokio::test]
    async fn concurrent_readers_share_a_refresh_only_for_matching_accounts() {
        let refresh = Refresh::new();
        let cache = Mutex::new(HashMap::new());
        let old = ["old".to_owned()];
        let new = ["new".to_owned()];
        let (started, wait) = tokio::sync::oneshot::channel();
        let first = refresh.run(&cache, Domestic, &old, async {
            wait.await.unwrap();
            Ok(catalog("first"))
        });
        let concurrent = refresh.run(&cache, Domestic, &old, async {
            panic!("duplicate network request for the same edition and accounts")
        });
        let changed = refresh.run(&cache, Domestic, &new, async { Ok(catalog("second")) });
        let (a, b, c, _) = tokio::join!(biased; first, concurrent, changed, async {
            started.send(()).unwrap();
        });
        assert_eq!(a.unwrap().ids, ["first"]);
        assert_eq!(b.unwrap().ids, ["first"]);
        assert_eq!(c.unwrap().ids, ["second"]);
        let cache = cache.lock().unwrap();
        assert_eq!(cache[&Domestic].accounts, new);
        assert_eq!(cache[&Domestic].data.ids, ["second"]);
    }

    #[tokio::test]
    async fn failure_with_stale_data_shortens_the_deadline_and_coalesces_retries() {
        let refresh = Refresh::new();
        let cache = Mutex::new(HashMap::new());
        refresh
            .run(&cache, Domestic, &[], async { Ok(catalog("old")) })
            .await
            .unwrap();
        let fetched = cache.lock().unwrap()[&Domestic].fetched;
        assert_eq!(
            *refresh.next.borrow(),
            fetched + Duration::from_secs(6 * 3600)
        );
        let mut waiter = Box::pin(refresh.wait());
        assert!(futures::poll!(&mut waiter).is_pending());
        let failure = refresh.run(&cache, Domestic, &[], async {
            tokio::task::yield_now().await;
            Err("offline".into())
        });
        let concurrent = refresh.run(&cache, Domestic, &[], async {
            panic!("a failed request should not cause a burst of retries")
        });
        let start = Instant::now();
        let (a, b) = tokio::join!(biased; failure, concurrent);
        assert!(a.is_err() && b.is_err());
        let retry = *refresh.next.borrow();
        assert!((start..=Instant::now()).contains(&(retry - Duration::from_secs(600))));
        assert_eq!(cache.lock().unwrap()[&Domestic].fetched, fetched);
        assert!(futures::poll!(&mut waiter).is_pending());
        refresh.next.send_replace(Instant::now());
        tokio::time::timeout(Duration::from_secs(2), waiter)
            .await
            .unwrap();
    }
}
