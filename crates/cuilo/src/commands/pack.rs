//! `pack list`, `pack show`, `pack add`, `pack search` and `pack capture`.

use anyhow::{Context as _, anyhow};
use cuilo_core::directory::{IndexedPack, Tier};
use cuilo_core::model::{Name, PackRef, VersionRange};
use cuilo_core::{CaptureRequest, Pack};
use cuilo_packs::listed_source;
use serde_json::json;

use super::Session;
use crate::cli::PackCommand;
use crate::context::Context;
use crate::ui::{Output, printable_line};

impl Session {
	pub(super) fn pack(self, context: &mut Context, command: &PackCommand) -> anyhow::Result<()> {
		match command {
			PackCommand::List => {
				let packs: Vec<_> = context.library.iter().map(summary).collect();
				if self.json {
					Output::json(&packs);
				} else {
					for pack in context.library.iter() {
						let manifest = pack.manifest();
						println!(
							"{} {}  {}",
							manifest.name,
							manifest.version,
							printable_line(pack.source().unwrap_or("local"))
						);
						let pieces: Vec<&str> = pack.pieces().map(|piece| piece.manifest().name.as_str()).collect();
						println!("  {}", pieces.join(", "));
					}
				}
				Ok(())
			}
			PackCommand::Show { pack } => {
				let pack = context
					.library
					.get(pack)
					.ok_or_else(|| anyhow!("no pack `{pack}` is loaded"))?;
				if self.json {
					let pieces: Vec<_> = pack.pieces().map(cuilo_core::pack::Piece::manifest).collect();
					Output::json(&json!({ "pack": summary(pack), "pieces": pieces }));
					return Ok(());
				}
				let manifest = pack.manifest();
				println!("{} {}", manifest.name, manifest.version);
				if let Some(description) = &manifest.description {
					println!("{}", printable_line(description));
				}
				let requires: Vec<String> = manifest
					.requires
					.iter()
					.map(|(reference, range)| format!("{reference} {range}"))
					.collect();
				if !requires.is_empty() {
					println!("requires: {}", requires.join(", "));
				}
				for piece in pack.pieces() {
					let piece = piece.manifest();
					println!(
						"\n{}/{}  {}",
						manifest.name,
						piece.name,
						printable_line(piece.description.as_deref().unwrap_or(""))
					);
					for (name, input) in &piece.inputs {
						let variants: Vec<&str> = input.variants().iter().map(Name::as_str).collect();
						let only = if variants.is_empty() {
							String::new()
						} else {
							format!(" (only {})", variants.join(", "))
						};
						println!(
							"  -i {name}=…  {}{only}",
							printable_line(input.description().unwrap_or(""))
						);
					}
					let variants: Vec<&str> = piece.variants.iter().map(|variant| variant.name.as_str()).collect();
					if !variants.is_empty() {
						println!("  variants: {}", variants.join(", "));
					}
				}
				Ok(())
			}
			PackCommand::Add { source, tier, .. } => {
				context.tier = tier.tier.map(Into::into);
				context.interactive = self.interactive;
				self.pack_add(context, source)
			}
			PackCommand::Search { query, tier } => self.search(context, &query.join(" "), tier.map(Into::into)),
			PackCommand::Capture(args) => {
				let plan = context
					.engine
					.plan_capture(&CaptureRequest {
						pack_dir: &args.pack_dir,
						pack: &args.pack,
						piece: &args.piece,
						files: &args.files,
						example: args.example.as_deref(),
						force: args.apply.force,
					})
					.context("cannot capture these files")?;
				self.finish(context, plan, &args.apply)
			}
			PackCommand::Propose(args) => crate::author::propose(context, args, self.json, self.interactive),
			PackCommand::New(_)
			| PackCommand::Keygen(_)
			| PackCommand::Build(_)
			| PackCommand::Publish(_)
			| PackCommand::Ci(_) => Ok(()),
		}
	}

	/// Shows the community directory's packs that match `query`, at `tier` or above.
	fn search(self, context: &Context, query: &str, tier: Option<Tier>) -> anyhow::Result<()> {
		let index = context.resolver()?.directory_index()?;
		let found: Vec<&IndexedPack> = index
			.search(query)
			.into_iter()
			.filter(|pack| tier.is_none_or(|tier| pack.tier >= tier))
			.collect();
		if self.json {
			Output::json(&found.iter().map(|pack| listed(pack)).collect::<Vec<_>>());
			return Ok(());
		}
		if found.is_empty() {
			let query = if query.is_empty() {
				String::new()
			} else {
				format!(" `{}`", printable_line(query))
			};
			println!("No pack in the directory matches{query}.");
			return Ok(());
		}
		for pack in found {
			let version = pack
				.latest()
				.map(|listed| listed.version.to_string())
				.unwrap_or_default();
			println!("{} {version}  {}", pack.id, pack.tier.label());
			println!("  {}", printable_line(&pack.description));
			let pieces: Vec<&str> = pack.pieces.iter().map(|piece| piece.name.as_str()).collect();
			let mut facts = vec![format!("pieces: {}", pieces.join(", "))];
			if !pack.stacks.is_empty() {
				facts.push(format!("stacks: {}", pack.stacks.join(", ")));
			}
			facts.push(pack.license.clone());
			println!("  {}", printable_line(&facts.join(" · ")));
			println!("  {}", add_command(pack));
		}
		Ok(())
	}

	/// Loads and verifies the pack at `source` and the packs it requires, and says what each requirement resolved to.
	fn pack_add(self, context: &mut Context, source: &str) -> anyhow::Result<()> {
		let pack = context.load(source, true)?;
		let listing = listed_source(source).and_then(|(id, _)| context.resolver().ok()?.listing(&id).ok());
		let required = context.requirements(&pack)?;
		context.admit(std::iter::once(&pack).chain(&required))?;
		let requirements = requirements(&pack, &required);
		if self.json {
			let mut report = summary(&pack);
			if let Some(listing) = &listing {
				report["listing"] = json!({ "id": listing.id, "tier": listing.tier });
			}
			report["resolved"] = requirements
				.iter()
				.map(
					|(by, reference, range, found)| json!({ "by": by, "source": reference, "range": range, "pack": summary(found) }),
				)
				.collect();
			Output::json(&report);
		} else if let Some(listing) = &listing {
			println!(
				"Loaded {} {} from the pack directory's `{}`, {} ({})\n  source: {}",
				pack.manifest().name,
				pack.manifest().version,
				listing.id,
				listing.tier.label(),
				verified(&pack),
				printable_line(pack.source().unwrap_or(source))
			);
		} else {
			println!(
				"Loaded {} {} from {} ({})",
				pack.manifest().name,
				pack.manifest().version,
				printable_line(pack.source().unwrap_or(source)),
				verified(&pack)
			);
			if !requirements.is_empty() {
				println!("Requires:");
			}
			for (by, reference, range, found) in &requirements {
				println!(
					"  {by} requires {reference} {range}: {} {} from {} ({})",
					found.manifest().name,
					found.manifest().version,
					printable_line(found.source().unwrap_or_default()),
					verified(found)
				);
			}
		}
		for found in required {
			context.library.add(found);
		}
		Ok(())
	}
}

/// Each requirement of `pack` and of the packs in `required`, with the pack it resolved to.
fn requirements<'a>(pack: &'a Pack, required: &'a [Pack]) -> Vec<(&'a Name, &'a PackRef, &'a VersionRange, &'a Pack)> {
	std::iter::once(pack)
		.chain(required)
		.flat_map(|by| {
			by.manifest().requires.iter().filter_map(move |(reference, range)| {
				let found = required
					.iter()
					.find(|found| found.source().and_then(PackRef::of_source).as_ref() == Some(reference))?;
				Some((&by.manifest().name, reference, range, found))
			})
		})
		.collect()
}

/// Who signed `pack`, and which GitHub repository attested it, as `pack add` says it.
fn verified(pack: &Pack) -> String {
	let signed = pack.signer().map_or_else(
		|| "not signed by a trusted key".to_owned(),
		|key| {
			format!(
				"signed by key {}",
				cuilo_packs::signer_id(key).unwrap_or_else(|| printable_line(key))
			)
		},
	);
	match pack.attested() {
		Some(repository) => format!("{signed}, attested by {}", printable_line(repository)),
		None => signed,
	}
}

/// The command that loads `pack` from the directory.
fn add_command(pack: &IndexedPack) -> String {
	if pack.tier == Tier::Reviewed {
		format!("cuilo pack add {}", pack.id)
	} else {
		format!("cuilo pack add {} --tier signed", pack.id)
	}
}

/// A directory pack as `pack search --json` reports it.
fn listed(pack: &IndexedPack) -> serde_json::Value {
	json!({
		"id": pack.id,
		"name": pack.name,
		"tier": pack.tier,
		"version": pack.latest().map(|listed| listed.version.to_string()),
		"description": pack.description,
		"license": pack.license,
		"homepage": pack.homepage,
		"kinds": pack.kinds,
		"stacks": pack.stacks,
		"pieces": pack.pieces.iter().map(|piece| piece.name.as_str()).collect::<Vec<_>>(),
		"signer": pack.signer.id,
		"add": add_command(pack),
	})
}

fn summary(pack: &Pack) -> serde_json::Value {
	let manifest = pack.manifest();
	json!({
		"name": manifest.name,
		"version": manifest.version.to_string(),
		"source": pack.source(),
		"digest": pack.digest(),
		"signer": pack.signer(),
		"attested": pack.attested(),
		"description": manifest.description,
		"requires": manifest.requires,
		"pieces": pack.pieces().map(|piece| piece.manifest().name.clone()).collect::<Vec<_>>(),
	})
}
