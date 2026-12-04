use calibre_catalogue::{Result, wireless_sync};
use serde_json::{Value, json};
use std::{env, fs, path::PathBuf};
fn main() -> Result<()> {
    let args: Vec<_> = env::args_os().skip(1).map(PathBuf::from).collect();
    let [root, input] = &args[..] else {
        return Err("Expected library and input JSON paths".into());
    };
    let case: Value = serde_json::from_slice(&fs::read(input)?)?;
    let r = wireless_sync::synchronize(
        root,
        None,
        &case["device"],
        &case["book"],
        case["now"].as_str().ok_or("Missing now")?.parse()?,
    )?;
    println!(
        "{}",
        json!({"force":r.force,"format":r.format,"future":r.future})
    );
    Ok(())
}
