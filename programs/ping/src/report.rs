pub const TEXT_CAPACITY: usize = 256;

pub struct Text {
    bytes: [u8; TEXT_CAPACITY],
    length: usize,
}

impl Text {
    pub const fn new() -> Self {
        Self { bytes: [0; TEXT_CAPACITY], length: 0 }
    }

    fn push_bytes(&mut self, bytes: &[u8]) {
        let end = self.length + bytes.len();
        if end > self.bytes.len() {
            return;
        }
        self.bytes[self.length..end].copy_from_slice(bytes);
        self.length = end;
    }

    pub fn push_str(&mut self, text: &str) {
        self.push_bytes(text.as_bytes());
    }

    pub fn push_u64(&mut self, mut value: u64) {
        let mut digits = [0u8; 20];
        let mut start = digits.len();
        if value == 0 {
            start -= 1;
            digits[start] = b'0';
        } else {
            while value != 0 {
                start -= 1;
                digits[start] = b'0' + (value % 10) as u8;
                value /= 10;
            }
        }
        self.push_bytes(&digits[start..]);
    }

    pub fn push_ip(&mut self, ip: u32) {
        for (index, part) in ip.to_be_bytes().into_iter().enumerate() {
            if index != 0 {
                self.push_str(".");
            }
            self.push_u64(u64::from(part));
        }
    }

    pub fn push_time(&mut self, micros: u64) {
        self.push_u64(micros / 1_000);
        self.push_str(".");
        let hundredths = (micros % 1_000) / 10;
        self.push_bytes(&[b'0' + (hundredths / 10) as u8, b'0' + (hundredths % 10) as u8]);
        self.push_str(" ms");
    }

    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.bytes[..self.length]).unwrap_or("")
    }
}

pub fn reply(ip: u32, number: u64, micros: u64) -> Text {
    let mut text = Text::new();
    text.push_str("Reply from ");
    text.push_ip(ip);
    text.push_str(": number ");
    text.push_u64(number);
    text.push_str(", ");
    text.push_time(micros);
    text.push_str("\n");
    text
}

pub fn no_answer(number: u64) -> Text {
    let mut text = Text::new();
    text.push_str("No answer to number ");
    text.push_u64(number);
    text.push_str("\n");
    text
}

pub struct Summary {
    sent: u64,
    received: u64,
    total_micros: u64,
    shortest: u64,
    longest: u64,
}

impl Summary {
    pub const fn new() -> Self {
        Self { sent: 0, received: 0, total_micros: 0, shortest: u64::MAX, longest: 0 }
    }

    pub fn record_sent(&mut self) {
        self.sent += 1;
    }

    pub fn record_reply(&mut self, micros: u64) {
        self.received += 1;
        self.total_micros += micros;
        self.shortest = self.shortest.min(micros);
        self.longest = self.longest.max(micros);
    }

    pub fn received(&self) -> u64 {
        self.received
    }

    pub fn sent(&self) -> u64 {
        self.sent
    }

    pub fn text(&self) -> Text {
        let mut text = Text::new();
        text.push_str("Summary: ");
        text.push_u64(self.sent);
        text.push_str(" sent, ");
        text.push_u64(self.received);
        text.push_str(" received, ");
        let lost = self.sent.saturating_sub(self.received);
        let percent = if self.sent == 0 { 0 } else { lost * 100 / self.sent };
        text.push_u64(percent);
        text.push_str("% lost; shortest=");
        if self.received == 0 {
            text.push_str("n/a");
        } else {
            text.push_time(self.shortest);
        }
        text.push_str(" average=");
        if self.received == 0 {
            text.push_str("n/a");
        } else {
            let average = (self.total_micros + self.received / 2) / self.received;
            text.push_time(average);
        }
        text.push_str(" longest=");
        if self.received == 0 {
            text.push_str("n/a");
        } else {
            text.push_time(self.longest);
        }
        text.push_str("\n");
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reply_and_timeout_text_are_formatted() {
        assert_eq!(
            reply(0x0a00_0202, 1, 0).as_str(),
            "Reply from 10.0.2.2: number 1, 0.00 ms\n"
        );
        assert_eq!(reply(0x0a00_0202, 2, 3_000).as_str(), "Reply from 10.0.2.2: number 2, 3.00 ms\n");
        assert_eq!(no_answer(2).as_str(), "No answer to number 2\n");
    }

    #[test]
    fn summary_counts_loss_and_round_trip_times() {
        let mut summary = Summary::new();
        for _ in 0..4 {
            summary.record_sent();
        }
        summary.record_reply(0);
        summary.record_reply(2_000);
        summary.record_reply(4_000);
        assert_eq!(summary.received(), 3);
        assert_eq!(
            summary.text().as_str(),
            "Summary: 4 sent, 3 received, 25% lost; shortest=0.00 ms average=2.00 ms longest=4.00 ms\n"
        );
        assert_eq!(
            Summary::new().text().as_str(),
            "Summary: 0 sent, 0 received, 0% lost; shortest=n/a average=n/a longest=n/a\n"
        );
    }
}
