pub use mantos_core::elf;
pub mod loader;

pub fn spawn(path: &str) -> Result<u32, ()> {
    crate::process::start(path).map_err(|_| ())
}

pub fn start(path: &str) -> Result<(), ()> {
    let pid = spawn(path)?;
    crate::process::wait(pid).map_err(|_| ())?;
    Ok(())
}

pub fn start_msh() -> Result<(), ()> {
    start("/bin/msh")
}
