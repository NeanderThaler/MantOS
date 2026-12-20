pub mod elf;
pub mod loader;

use crate::fs;

pub fn spawn(path: &str) -> Result<u32, ()> {
    spawn_detailed(path).map_err(|_| ())
}

pub fn spawn_detailed(path: &str) -> Result<u32, i32> {
    let mut file_system = fs::file_system().ok_or(crate::process::ERROR_NOT_FOUND)?;
    crate::process::create_from_elf(&mut file_system, path)
}

pub fn spawn_detailed_with_args(path: &str, args: &[&str]) -> Result<u32, i32> {
    let mut file_system = fs::file_system().ok_or(crate::process::ERROR_NOT_FOUND)?;
    crate::process::create_from_elf_with_args(&mut file_system, path, args)
}

pub fn start(path: &str) -> Result<(), ()> {
    let pid = spawn(path)?;
    crate::process::wait(pid).map_err(|_| ())?;
    Ok(())
}

pub fn start_msh() -> Result<(), ()> {
    start("/bin/msh")
}
