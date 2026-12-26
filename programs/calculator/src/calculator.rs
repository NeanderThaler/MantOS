pub const ENTRY_CAPACITY: usize = 32;
/// Two formatted values, an operator, `=` and the spaces between them.
pub const EXPRESSION_CAPACITY: usize = 64;
const SCALE: i64 = 1000;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Operation {
    Add,
    Subtract,
    Multiply,
    Divide,
}

/// Integer-scaled decimal arithmetic keeps the no_std program small while
/// supporting three fractional digits without floating-point formatting.
pub struct Calculator {
    entry: [u8; ENTRY_CAPACITY],
    entry_len: usize,
    accumulator: i64,
    pending: Option<Operation>,
    waiting: bool,
    error: bool,
    /// The evaluation shown above the result; it does not affect arithmetic.
    evaluated: Option<(i64, Operation, i64)>,
}

impl Calculator {
    pub const fn new() -> Self {
        let mut entry = [0; ENTRY_CAPACITY];
        entry[0] = b'0';
        Self {
            entry,
            entry_len: 1,
            accumulator: 0,
            pending: None,
            waiting: false,
            error: false,
            evaluated: None,
        }
    }

    pub fn clear(&mut self) {
        *self = Self::new();
    }

    pub fn display(&self) -> &[u8] {
        &self.entry[..self.entry_len]
    }

    pub fn is_error(&self) -> bool {
        self.error
    }

    /// Writes the pending or last evaluated operation as Latin-1 text and
    /// returns its length.
    pub fn expression(&self, output: &mut [u8; EXPRESSION_CAPACITY]) -> usize {
        let (left, operation, right) = match (self.pending, self.evaluated) {
            (Some(operation), _) => (self.accumulator, operation, None),
            (None, Some((left, operation, right))) => (left, operation, Some(right)),
            (None, None) => return 0,
        };
        let mut len = format_scaled(left, output);
        output[len..len + 3].copy_from_slice(&[b' ', operation.symbol(), b' ']);
        len += 2;
        if let Some(right) = right {
            len += 1;
            len += format_scaled(right, &mut output[len..]);
            output[len..len + 2].copy_from_slice(b" =");
            len += 2;
        }
        len
    }

    fn clear_entry(&mut self) {
        self.entry = [0; ENTRY_CAPACITY];
        self.entry[0] = b'0';
        self.entry_len = 1;
    }

    fn set_scaled(&mut self, value: i64) {
        self.entry_len = format_scaled(value, &mut self.entry);
    }

    fn value(&self) -> Option<i64> {
        parse_entry(self.display())
    }

    fn fail(&mut self) {
        self.error = true;
        self.pending = None;
        self.evaluated = None;
        self.waiting = true;
        self.entry = [0; ENTRY_CAPACITY];
        self.entry[..5].copy_from_slice(b"Error");
        self.entry_len = 5;
    }

    pub fn input_digit(&mut self, digit: u8) {
        if self.error {
            self.clear();
        }
        self.evaluated = None;
        if self.waiting {
            self.clear_entry();
            self.waiting = false;
        }
        let fractional_digits = self
            .display()
            .iter()
            .rev()
            .take_while(|&&byte| byte != b'.')
            .count();
        if self.display().contains(&b'.') && fractional_digits >= 3 {
            return;
        }
        if self.entry_len == 1 && self.entry[0] == b'0' {
            self.entry[0] = digit;
            return;
        }
        if self.entry_len == 2 && self.entry[0] == b'-' && self.entry[1] == b'0' {
            self.entry[1] = digit;
            return;
        }
        if self.entry_len < ENTRY_CAPACITY {
            self.entry[self.entry_len] = digit;
            self.entry_len += 1;
        }
    }

    pub fn input_decimal(&mut self) {
        if self.error {
            self.clear();
        }
        self.evaluated = None;
        if self.waiting {
            self.clear_entry();
            self.waiting = false;
        }
        if self.display().contains(&b'.') || self.entry_len == ENTRY_CAPACITY {
            return;
        }
        self.entry[self.entry_len] = b'.';
        self.entry_len += 1;
    }

    pub fn backspace(&mut self) {
        if self.error {
            self.clear();
            return;
        }
        self.evaluated = None;
        self.waiting = false;
        if self.entry_len > 1 {
            self.entry_len -= 1;
        }
        if self.entry_len == 0 || (self.entry_len == 1 && self.entry[0] != b'0') {
            self.clear_entry();
        }
    }

    pub fn toggle_sign(&mut self) {
        if self.error {
            self.clear();
        }
        self.evaluated = None;
        self.waiting = false;
        if self.entry[0] == b'-' {
            self.entry.copy_within(1..self.entry_len, 0);
            self.entry_len -= 1;
        } else if self.entry_len < ENTRY_CAPACITY {
            self.entry.copy_within(..self.entry_len, 1);
            self.entry[0] = b'-';
            self.entry_len += 1;
        }
    }

    pub fn percent(&mut self) {
        if self.error {
            return;
        }
        let Some(value) = self.value() else {
            self.fail();
            return;
        };
        self.evaluated = None;
        self.waiting = false;
        self.set_scaled(value / 100);
    }

    pub fn operator(&mut self, operation: Operation) {
        if self.error {
            return;
        }
        if self.waiting {
            self.pending = Some(operation);
            return;
        }
        let Some(value) = self.value() else {
            self.fail();
            return;
        };
        self.evaluated = None;
        if let Some(previous) = self.pending.take() {
            let Some(result) = apply(previous, self.accumulator, value) else {
                self.fail();
                self.evaluated = Some((self.accumulator, previous, value));
                return;
            };
            self.accumulator = result;
        } else {
            self.accumulator = value;
        }
        self.pending = Some(operation);
        self.waiting = true;
        self.set_scaled(self.accumulator);
    }

    pub fn equals(&mut self) {
        if self.error {
            return;
        }
        let Some(operation) = self.pending.take() else {
            self.waiting = true;
            return;
        };
        let value = if self.waiting {
            self.accumulator
        } else {
            let Some(value) = self.value() else {
                self.fail();
                return;
            };
            value
        };
        let evaluated = (self.accumulator, operation, value);
        let Some(result) = apply(operation, self.accumulator, value) else {
            self.fail();
            self.evaluated = Some(evaluated);
            return;
        };
        self.evaluated = Some(evaluated);
        self.accumulator = result;
        self.set_scaled(result);
        self.waiting = true;
    }
}

impl Operation {
    /// The Latin-1 code of the sign shown on the key and in the expression.
    pub fn symbol(self) -> u8 {
        match self {
            Self::Add => b'+',
            Self::Subtract => b'-',
            Self::Multiply => 0xd7,
            Self::Divide => 0xf7,
        }
    }
}

fn apply(operation: Operation, left: i64, right: i64) -> Option<i64> {
    let left_wide = i128::from(left);
    let right_wide = i128::from(right);
    let result = match operation {
        Operation::Add => left_wide + right_wide,
        Operation::Subtract => left_wide - right_wide,
        Operation::Multiply => left_wide * right_wide / i128::from(SCALE),
        Operation::Divide => {
            if right == 0 {
                return None;
            }
            left_wide * i128::from(SCALE) / right_wide
        }
    };
    i64::try_from(result).ok()
}

fn parse_entry(entry: &[u8]) -> Option<i64> {
    if entry.is_empty() {
        return None;
    }
    let mut index = 0;
    let negative = entry[0] == b'-';
    if negative {
        index = 1;
    }
    let mut whole = 0i128;
    let mut fraction = 0i128;
    let mut fraction_digits = 0;
    let mut saw_digit = false;
    while index < entry.len() && entry[index].is_ascii_digit() {
        saw_digit = true;
        whole = whole.checked_mul(10)?.checked_add(i128::from(entry[index] - b'0'))?;
        index += 1;
    }
    if index < entry.len() && entry[index] == b'.' {
        index += 1;
        while index < entry.len() && entry[index].is_ascii_digit() && fraction_digits < 3 {
            saw_digit = true;
            fraction = fraction * 10 + i128::from(entry[index] - b'0');
            fraction_digits += 1;
            index += 1;
        }
    }
    if index != entry.len() || !saw_digit {
        return None;
    }
    while fraction_digits < 3 {
        fraction *= 10;
        fraction_digits += 1;
    }
    let value = whole.checked_mul(i128::from(SCALE))?.checked_add(fraction)?;
    let value = if negative { -value } else { value };
    i64::try_from(value).ok()
}

fn unsigned_digits(mut value: u128, output: &mut [u8]) -> usize {
    let mut reversed = [0u8; 40];
    let mut count = 0;
    loop {
        reversed[count] = b'0' + (value % 10) as u8;
        count += 1;
        value /= 10;
        if value == 0 {
            break;
        }
    }
    for index in 0..count {
        output[index] = reversed[count - index - 1];
    }
    count
}

fn format_scaled(value: i64, output: &mut [u8]) -> usize {
    let negative = value < 0;
    let magnitude = if negative {
        -(value as i128) as u128
    } else {
        value as u128
    };
    let whole = magnitude / SCALE as u128;
    let fraction = (magnitude % SCALE as u128) as u32;
    let mut temporary = [0u8; 40];
    let mut len = 0;
    if negative {
        temporary[len] = b'-';
        len += 1;
    }
    len += unsigned_digits(whole, &mut temporary[len..]);
    if fraction != 0 {
        temporary[len] = b'.';
        len += 1;
        let mut digits = [
            b'0' + (fraction / 100) as u8,
            b'0' + ((fraction / 10) % 10) as u8,
            b'0' + (fraction % 10) as u8,
        ];
        let mut count = 3;
        while count > 0 && digits[count - 1] == b'0' {
            count -= 1;
        }
        temporary[len..len + count].copy_from_slice(&digits[..count]);
        len += count;
        digits.fill(0);
    }
    output[..len].copy_from_slice(&temporary[..len]);
    len
}

#[cfg(test)]
mod tests {
    use super::*;

    fn digit(calculator: &mut Calculator, digit: u8) {
        calculator.input_digit(b'0' + digit);
    }

    #[test]
    fn adds_and_chains_operations() {
        let mut calculator = Calculator::new();
        digit(&mut calculator, 1);
        digit(&mut calculator, 2);
        calculator.operator(Operation::Add);
        digit(&mut calculator, 7);
        calculator.equals();
        assert_eq!(calculator.display(), b"19");

        calculator.operator(Operation::Multiply);
        digit(&mut calculator, 2);
        calculator.equals();
        assert_eq!(calculator.display(), b"38");
    }

    #[test]
    fn supports_decimal_multiplication_and_division() {
        let mut calculator = Calculator::new();
        digit(&mut calculator, 1);
        calculator.input_decimal();
        digit(&mut calculator, 5);
        calculator.operator(Operation::Multiply);
        digit(&mut calculator, 2);
        calculator.equals();
        assert_eq!(calculator.display(), b"3");

        calculator.clear();
        digit(&mut calculator, 7);
        calculator.operator(Operation::Divide);
        digit(&mut calculator, 2);
        calculator.equals();
        assert_eq!(calculator.display(), b"3.5");
    }

    #[test]
    fn backspace_preserves_a_negative_multi_digit_value() {
        let mut calculator = Calculator::new();
        digit(&mut calculator, 1);
        digit(&mut calculator, 2);
        calculator.toggle_sign();
        calculator.backspace();
        assert_eq!(calculator.display(), b"-1");
    }

    #[test]
    fn limits_fraction_to_three_digits() {
        let mut calculator = Calculator::new();
        digit(&mut calculator, 1);
        calculator.input_decimal();
        for number in [2, 3, 4, 5, 6] {
            digit(&mut calculator, number);
        }
        assert_eq!(calculator.display(), b"1.234");
    }

    fn expression(calculator: &Calculator) -> std::vec::Vec<u8> {
        let mut output = [0; EXPRESSION_CAPACITY];
        let len = calculator.expression(&mut output);
        output[..len].to_vec()
    }

    #[test]
    fn expression_follows_pending_and_evaluated_operations() {
        let mut calculator = Calculator::new();
        digit(&mut calculator, 8);
        assert_eq!(expression(&calculator), b"");
        calculator.operator(Operation::Divide);
        assert_eq!(expression(&calculator), b"8 \xf7");
        digit(&mut calculator, 0);
        calculator.equals();
        assert_eq!(expression(&calculator), b"8 \xf7 0 =");
        digit(&mut calculator, 4);
        assert_eq!(expression(&calculator), b"");

        // The longest possible values still fit the buffer.
        calculator.evaluated = Some((i64::MIN, Operation::Subtract, i64::MIN));
        assert_eq!(expression(&calculator).len(), 47);
    }

    #[test]
    fn division_by_zero_is_recoverable() {
        let mut calculator = Calculator::new();
        digit(&mut calculator, 8);
        calculator.operator(Operation::Divide);
        digit(&mut calculator, 0);
        calculator.equals();
        assert_eq!(calculator.display(), b"Error");
        calculator.clear();
        digit(&mut calculator, 4);
        assert_eq!(calculator.display(), b"4");
    }
}
