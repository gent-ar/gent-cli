pub(crate) const OUTPUT_TAIL_BYTES: usize = 64 * 1024;
const RECORDED_OUTPUT_BYTES: usize = 1024 * 1024;

#[derive(Default)]
pub(crate) struct Output {
    tail: Vec<u8>,
    pending: Vec<u8>,
    recorded: usize,
    total: u64,
}

impl Output {
    pub(crate) fn push(&mut self, bytes: &[u8]) {
        self.total += bytes.len() as u64;
        self.tail.extend_from_slice(bytes);
        if self.tail.len() > OUTPUT_TAIL_BYTES {
            self.tail.drain(..self.tail.len() - OUTPUT_TAIL_BYTES);
        }
        let room = RECORDED_OUTPUT_BYTES.saturating_sub(self.recorded + self.pending.len());
        self.pending
            .extend_from_slice(&bytes[..bytes.len().min(room)]);
    }

    pub(crate) fn take_pending(&mut self) -> String {
        let window = self.pending.len().min(OUTPUT_TAIL_BYTES);
        let complete = complete_prefix(&self.pending[..window]);
        let text = decode_tail(&self.pending[..complete]);
        self.pending.drain(..complete);
        self.recorded += complete;
        text
    }

    pub(crate) fn finish(&mut self) -> (String, u64) {
        (decode_tail(&self.tail), self.total)
    }
}

fn complete_prefix(bytes: &[u8]) -> usize {
    match std::str::from_utf8(bytes) {
        Ok(_) => bytes.len(),
        Err(error) if error.error_len().is_none() => error.valid_up_to(),
        Err(_) => bytes.len(),
    }
}

fn decode_tail(bytes: &[u8]) -> String {
    let start = bytes
        .iter()
        .take(4)
        .position(|byte| byte & 0b1100_0000 != 0b1000_0000)
        .unwrap_or(0);
    String::from_utf8_lossy(&bytes[start..]).into_owned()
}
