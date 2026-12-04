//! Read USB descriptors from a Linux sysfs devices directory.
use std::{
    env,
    io::{self, Write},
    path::PathBuf,
};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let base = env::args_os()
        .nth(1)
        .map(PathBuf::from)
        .ok_or("usage: calibre-device-scan <sysfs-usb-devices-directory>")?;
    let mut stdout = io::stdout().lock();
    serde_json::to_writer(&mut stdout, &calibre_devices::scanner::scan(&base)?)?;
    stdout.flush()?;
    Ok(())
}
