//! Records the target triple, which names the release binary `upgrade` downloads, and the install script this
//! version is released with, whose SHA-256 the workflow of `pack ci` pins.

use std::error::Error;
use std::path::PathBuf;

fn main() -> Result<(), Box<dyn Error>> {
	if let Ok(target) = std::env::var("TARGET") {
		println!("cargo::rustc-env=CUILO_TARGET={target}");
	}
	let crate_dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR")?);
	// `install` links to the repository's `install/` and holds real copies in a published crate; a checkout without
	// symlink support has a plain file there instead.
	let script = [
		crate_dir.join("install/install.sh"),
		crate_dir.join("../../install/install.sh"),
	]
	.into_iter()
	.find(|file| file.is_file())
	.ok_or("the install script is missing")?;
	println!("cargo::rerun-if-changed=build.rs");
	println!("cargo::rerun-if-changed={}", script.display());
	println!("cargo::rustc-env=CUILO_INSTALL_SH={}", script.canonicalize()?.display());
	Ok(())
}
