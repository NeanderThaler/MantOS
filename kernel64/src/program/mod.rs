pub mod elf;
pub mod loader;

use crate::fs;

pub fn spawn(path: &str) -> Result<u32, ()> {
    let mut file_system = fs::file_system().ok_or(())?;
    crate::process::create_from_elf(&mut file_system, path).map_err(|_| ())
}

pub fn start(path: &str) -> Result<(), ()> {
    let pid = spawn(path)?;
    crate::process::wait(pid).map_err(|_| ())?;
    Ok(())
}

pub fn start_msh() -> Result<(), ()> {
    start("/bin/msh")
}
