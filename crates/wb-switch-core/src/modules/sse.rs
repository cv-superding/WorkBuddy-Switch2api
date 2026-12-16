/// 按字节收齐一行后才解码 UTF-8；兼容跨网络块的 CRLF 和多行 data。
#[derive(Default)]
pub(super) struct SseDecoder {
    line: Vec<u8>,
    data: Vec<String>,
    skip_lf: bool,
}

impl SseDecoder {
    pub(super) fn push(&mut self, chunk: &[u8]) -> Vec<String> {
        let mut events = Vec::new();
        for &byte in chunk {
            if self.skip_lf {
                self.skip_lf = false;
                if byte == b'\n' {
                    continue;
                }
            }
            if byte != b'\r' && byte != b'\n' {
                self.line.push(byte);
                continue;
            }
            self.skip_lf = byte == b'\r';
            if self.line.is_empty() {
                if !self.data.is_empty() {
                    events.push(self.data.join("\n"));
                    self.data.clear();
                }
            } else if let Some(data) = self.line.strip_prefix(b"data:") {
                let data = data.strip_prefix(b" ").unwrap_or(data);
                self.data.push(String::from_utf8_lossy(data).into_owned());
            }
            self.line.clear();
        }
        events
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn byte_chunks_keep_utf8_and_crlf_event_boundaries() {
        let mut decoder = SseDecoder::default();
        let mut events = Vec::new();
        for byte in "data: 你好🌍\r\n\r\ndata: [DONE]\r\n\r\n".as_bytes() {
            events.extend(decoder.push(&[*byte]));
        }
        assert_eq!(events, ["你好🌍", "[DONE]"]);
    }

    #[test]
    fn multiline_data_keeps_newlines_and_ignores_comments() {
        let mut decoder = SseDecoder::default();
        let events = decoder.push(b": heartbeat\nevent: message\ndata: {\"a\":\ndata: 1}\n\ndata:  two spaces\n\n");
        assert_eq!(events, ["{\"a\":\n1}", " two spaces"]);
    }

    #[test]
    fn incomplete_events_wait_for_the_next_chunk() {
        let mut decoder = SseDecoder::default();
        assert!(decoder.push(b"data: first\n").is_empty());
        assert_eq!(decoder.push(b"\ndata: second\r"), ["first"]);
        assert_eq!(decoder.push(b"\r"), ["second"]);
        assert!(decoder.push(b"\ndata: unfinished").is_empty());
    }
}
