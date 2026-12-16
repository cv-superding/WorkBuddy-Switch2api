//! Pure update-guard health calculation. No registry, ACL or client access.

pub(crate) fn fully_disabled(
    env_disabled: bool,
    installs_needing_patch: u32,
    cache_frozen: bool,
    cache_active: bool,
    has_installs: bool,
) -> bool {
    env_disabled && installs_needing_patch == 0 && cache_frozen && !cache_active && has_installs
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disabled_requires_every_protection_layer_and_no_active_package() {
        // Literal expectations: each necessary condition is independently absent.
        for (name, env_disabled, unpatched, frozen, active, installed, expected) in [
            ("complete protection", true, 0, true, false, true, true),
            (
                "update source is not blackholed",
                false,
                0,
                true,
                false,
                true,
                false,
            ),
            (
                "one install still permits startup update",
                true,
                1,
                true,
                false,
                true,
                false,
            ),
            (
                "several installs still need patching",
                true,
                3,
                true,
                false,
                true,
                false,
            ),
            (
                "staging directory is writable",
                true,
                0,
                false,
                false,
                true,
                false,
            ),
            (
                "active installer remains despite freeze",
                true,
                0,
                true,
                true,
                true,
                false,
            ),
            (
                "no installation was discovered",
                true,
                0,
                true,
                false,
                false,
                false,
            ),
            ("all layers absent", false, 2, false, true, false, false),
        ] {
            assert_eq!(
                fully_disabled(env_disabled, unpatched, frozen, active, installed),
                expected,
                "{name}",
            );
        }
    }
}
