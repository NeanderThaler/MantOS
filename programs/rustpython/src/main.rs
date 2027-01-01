use rustpython_vm::{Interpreter, PyResult};

fn evaluate(source: &str) -> PyResult<u32> {
    Interpreter::without_stdlib(Default::default()).enter(|vm| {
        let scope = vm.new_scope_with_builtins();
        let value = vm.run_block_expr(scope, source)?;
        let value = value.try_int(vm)?;
        value.try_to_primitive(vm)
    })
}

fn main() {
    let answer = evaluate("6 * 7").expect("embedded Python expression should run");
    assert_eq!(answer, 42);
    println!("RustPython evaluated 6 * 7 = {answer}");
}

#[cfg(test)]
mod tests {
    use super::evaluate;

    fn evaluate_on_large_stack(source: &str) -> Result<u32, String> {
        let source = source.to_owned();
        std::thread::Builder::new()
            .stack_size(16 * 1024 * 1024)
            .spawn(move || evaluate(&source).map_err(|_| "Python evaluation failed".to_owned()))
            .expect("failed to start evaluation thread")
            .join()
            .map_err(|_| "evaluation thread panicked".to_owned())?
    }

    #[test]
    fn evaluates_an_embedded_python_expression() {
        assert_eq!(evaluate_on_large_stack("6 * 7").unwrap(), 42);
    }

    #[test]
    fn returns_python_exceptions_to_the_host() {
        assert!(evaluate_on_large_stack("1 / 0").is_err());
    }
}
