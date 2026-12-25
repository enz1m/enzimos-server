//! Opens the checksum layer (dm-integrity) of a volume. Every place that opens
//! one for use goes through here, because the options have to be the same.
use super::Result;
use super::linux::command;

pub(super) fn open(volume: &str, name: &str) -> Result<()> {
    open_with(volume, name, &[])
}

pub(super) fn open_with(volume: &str, name: &str, options: &[&str]) -> Result<()> {
    let mut args = vec!["open", "--buffer-sectors", "128"];
    args.extend(options);
    args.extend([volume, name]);
    command("integritysetup", &args).map(drop)
}
