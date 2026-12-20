pub mod elf;
pub mod loader;

use crate::arch::x86_64::user;
use crate::fs;

pub fn start_msh() -> Result<(), ()> {
    let file_system = fs::file_system().ok_or(())?;
    let entry = loader::load(file_system, "/bin/msh").ok_or(())?;
    user::enter_user_mode(entry, 0x800000);
    Ok(())
}
