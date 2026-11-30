//! Stdio JSON-RPC 2.0 API for the engine: one message per line, plans applied by id; clients ask the
//! user before `plan.verify`, which runs the plan's code, as before `plan.apply`. [`Calls::read_only`]
//! offers the methods that change nothing. What cuilo warns about while it answers, such as a list of revoked
//! signing keys it could not refresh, comes as the response's `notes`, `[{ "message": … }]`, not on stderr.

use std::collections::BTreeMap;
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use cuilo_core::directory::Tier;
use cuilo_core::engine::{RemoveRequest, RemoveTarget};
use cuilo_core::migrate::{AstGrep, MigrateError};
use cuilo_core::model::PackRef;
use cuilo_core::plan::{OnConflict, Plan, Selection, Validated};
use cuilo_core::policy::{Namespaces, PolicyError, Violations};
use cuilo_core::workspace::{EntryKind, TrustedProjects, check_user_cache_dir};
use cuilo_core::{
	CaptureRequest, DiskFs, Engine, EngineError, Event, EventSink, Fs, Pack, PieceRequest, RelPath, UpdateRequest,
	UserConfig, Values,
};
use cuilo_packs::directory::DirectoryDownload;
use cuilo_packs::revocations::capture_warnings;
use cuilo_packs::{Credentials, Library, PackSpec, PolicyDownload, Resolver, SourceError, listed_source};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value as Json, json};

const PARSE_ERROR: i64 = -32700;
const INVALID_REQUEST: i64 = -32600;
const METHOD_NOT_FOUND: i64 = -32601;
const INVALID_PARAMS: i64 = -32602;
const ENGINE_ERROR: i64 = -32000;
const READ_ONLY: i64 = -32001;

/// The methods a read-only session serves: none writes to disk, downloads or runs another program.
const READ_ONLY_METHODS: [&str; 17] = [
	"project.detect",
	"pack.add",
	"pack.load",
	"pack.list",
	"piece.describe",
	"plan.create",
	"plan.update",
	"plan.adopt",
	"plan.remove",
	"pack.capture",
	"plan.hunks",
	"plan.select",
	"plan.installs",
	"plan.discard",
	"status",
	"why",
	"history.list",
];

/// Serves requests from `input` until it ends, writing responses and events to `output`.
pub fn serve<W: Write + Send + 'static>(root: &Path, input: impl BufRead, output: W) -> io::Result<W> {
	let user = UserConfig::load().map_err(io::Error::other)?;
	serve_with(root, user, input, output)
}

/// Like [`serve`], with an explicit user config; returns `output` when `input` ends.
pub fn serve_with<W: Write + Send + 'static>(
	root: &Path,
	user: UserConfig,
	input: impl BufRead,
	output: W,
) -> io::Result<W> {
	check_user_cache_dir().map_err(io::Error::other)?;
	let output = Output(Arc::new(Mutex::new(output)));
	let mut session = Session::new(root, user, output.clone(), false).map_err(io::Error::other)?;
	for line in input.lines() {
		let line = line?;
		if line.trim().is_empty() {
			continue;
		}
		if let Some(response) = session.handle(&line) {
			output.write(&response)?;
		}
	}
	drop(session);
	Arc::try_unwrap(output.0)
		.map(|output| output.into_inner().unwrap_or_else(PoisonError::into_inner))
		.map_err(|_| io::Error::other("output is still in use"))
}

/// The shared output stream, written one message per line.
struct Output<W>(Arc<Mutex<W>>);

impl<W> Clone for Output<W> {
	fn clone(&self) -> Self {
		Self(Arc::clone(&self.0))
	}
}

impl<W: Write> Output<W> {
	fn write(&self, message: &Json) -> io::Result<()> {
		let mut output = self.0.lock().unwrap_or_else(PoisonError::into_inner);
		serde_json::to_writer(&mut *output, message)?;
		output.write_all(b"\n")?;
		output.flush()
	}
}

impl<W: Write + Send> EventSink for Output<W> {
	fn emit(&self, event: &Event<'_>) {
		let params = match event {
			Event::Wrote(path) => json!({ "kind": "wrote", "path": path }),
			Event::Removed(path) => json!({ "kind": "removed", "path": path }),
			Event::Applied { transaction, changes } => {
				json!({ "kind": "applied", "transaction": transaction, "changes": changes })
			}
			Event::RolledBack(transaction) => json!({ "kind": "rolled_back", "transaction": transaction }),
			Event::Undone(transaction) => json!({ "kind": "undone", "transaction": transaction }),
			_ => return,
		};
		let _ = self.write(&json!({ "jsonrpc": "2.0", "method": "event", "params": params }));
	}
}

/// A failed call: a JSON-RPC error code, a message and optional details.
#[derive(Debug)]
pub struct RpcError {
	/// JSON-RPC error code.
	pub code: i64,
	/// What went wrong.
	pub message: String,
	/// Details, such as the problems of a rejected plan.
	pub data: Option<Json>,
}

/// The JSON-RPC methods as direct calls, for servers such as MCP that speak another protocol.
pub struct Calls {
	session: Session<io::Sink>,
}

impl Calls {
	/// A session for the project at `root`; engine events are dropped.
	pub fn open(root: &Path, user: UserConfig) -> Result<Self, String> {
		Self::new(root, user, false)
	}

	/// A session that writes nothing to disk, downloads nothing and runs no other program. It refuses
	/// `plan.apply`, `plan.verify` and `history.undo`, loads packs only from folders and the user's cache,
	/// and plans without the project's formatters, the user's external patchers or ast-grep migrations.
	pub fn read_only(root: &Path, user: UserConfig) -> Result<Self, String> {
		Self::new(root, user, true)
	}

	fn new(root: &Path, user: UserConfig, read_only: bool) -> Result<Self, String> {
		check_user_cache_dir().map_err(|error| error.to_string())?;
		let output = Output(Arc::new(Mutex::new(io::sink())));
		Ok(Self {
			session: Session::new(root, user, output, read_only).map_err(|error| error.to_string())?,
		})
	}

	/// Calls `method` with `params`, exactly as a JSON-RPC request would.
	pub fn call(&mut self, method: &str, params: Json) -> Result<Json, RpcError> {
		self.session.call(method, params)
	}
}

impl RpcError {
	fn new(code: i64, message: impl Into<String>) -> Self {
		Self {
			code,
			message: message.into(),
			data: None,
		}
	}
}

impl From<SourceError> for RpcError {
	fn from(error: SourceError) -> Self {
		let data = match &error {
			SourceError::Policy(violations) => Some(json!({ "violations": violations })),
			_ => None,
		};
		Self {
			code: ENGINE_ERROR,
			message: error.to_string(),
			data,
		}
	}
}

impl From<EngineError> for RpcError {
	fn from(error: EngineError) -> Self {
		let data = match &error {
			EngineError::Rejected(rejected) => serde_json::to_value(rejected).ok(),
			EngineError::RequiredBy(dependents) => Some(json!({ "dependents": dependents })),
			EngineError::Policy(PolicyError::Violated(violations)) => Some(json!({ "violations": violations })),
			_ => None,
		};
		Self {
			code: ENGINE_ERROR,
			message: error.to_string(),
			data,
		}
	}
}

struct Session<W> {
	engine: LazyEngine<W>,
	packs: Library,
	plans: BTreeMap<u64, Plan<Validated>>,
	next_plan: u64,
	/// Warnings not sent yet: they go with the next result that is an object, or the next error.
	notes: Vec<String>,
}

/// Opens the engine on first use, again after a failed open, and again when the project's trust
/// changed, so `cuilo trust --revoke` stops a running session from running the project's tools.
struct LazyEngine<W> {
	root: PathBuf,
	user: UserConfig,
	output: Output<W>,
	/// Whether the session changes nothing; it then never trusts the project.
	read_only: bool,
	/// The engine, and whether the project was trusted when it opened.
	engine: Option<(Engine, bool)>,
}

impl<W: Write + Send + 'static> LazyEngine<W> {
	fn get(&mut self) -> Result<&Engine, RpcError> {
		let trusted = !self.read_only
			&& TrustedProjects::load()
				.map_err(EngineError::from)?
				.allows(self.user.tools.trust, &self.root)
				== Some(true);
		let engine = match self.engine.take() {
			Some((engine, opened_trusted)) if opened_trusted == trusted => engine,
			_ => self.open(trusted)?,
		};
		Ok(&self.engine.insert((engine, trusted)).0)
	}

	/// The packs `pack` requires, resolved against the lockfile like any source this session loads.
	fn required(&mut self, pack: &Pack) -> Result<Vec<Pack>, RpcError> {
		if pack.manifest().requires.is_empty() {
			return Ok(Vec::new());
		}
		let (root, user, offline) = (self.root.clone(), self.user.clone(), self.read_only);
		let engine = self.get()?;
		let lock = engine.lockfile()?;
		Ok(resolver(root, engine, &user, offline)?.requirements(pack, &lock)?)
	}

	/// A read-only engine sees the project through [`ReadOnlyFs`] and has no formatter, only the built-in
	/// patchers and [`NoAstGrep`].
	fn open(&self, trusted: bool) -> Result<Engine, RpcError> {
		let builder = Engine::builder().sink(self.output.clone());
		if !self.read_only {
			return Ok(
				builder
					.user_config(self.user.clone())
					.project_tools(trusted)
					.policy_fetch(PolicyDownload::https(Credentials::new(self.user.auth.clone())))
					.reviewed_packs(DirectoryDownload::https())
					.open(&self.root)?,
			);
		}
		let disk = DiskFs::open(&self.root).map_err(|error| {
			RpcError::new(
				ENGINE_ERROR,
				format!("could not open `{}`: {error}", self.root.display()),
			)
		})?;
		let mut user = self.user.clone();
		user.patchers.clear();
		Ok(
			builder
				.user_config(user)
				.ast_grep(NoAstGrep)
				.reviewed_packs(DirectoryDownload::cached())
				.open_fs(Arc::new(ReadOnlyFs(disk)))?,
		)
	}
}

/// The project on disk for a read-only session: reads go to the disk, and every write fails.
#[derive(Debug)]
struct ReadOnlyFs(DiskFs);

fn refused(path: &RelPath) -> io::Error {
	io::Error::new(
		io::ErrorKind::PermissionDenied,
		format!("this session is read-only, so it does not change `{path}`"),
	)
}

impl Fs for ReadOnlyFs {
	fn entry(&self, path: &RelPath) -> io::Result<Option<EntryKind>> {
		self.0.entry(path)
	}

	fn read(&self, path: &RelPath) -> io::Result<Vec<u8>> {
		self.0.read(path)
	}

	fn read_limited(&self, path: &RelPath, limit: u64) -> io::Result<Option<Vec<u8>>> {
		self.0.read_limited(path, limit)
	}

	fn write(&self, path: &RelPath, _bytes: &[u8]) -> io::Result<()> {
		Err(refused(path))
	}

	fn create_new(&self, path: &RelPath, _bytes: &[u8]) -> io::Result<()> {
		Err(refused(path))
	}

	fn create_dir(&self, path: &RelPath) -> io::Result<()> {
		Err(refused(path))
	}

	fn remove_file(&self, path: &RelPath) -> io::Result<()> {
		Err(refused(path))
	}

	fn remove_dir(&self, path: &RelPath) -> io::Result<()> {
		Err(refused(path))
	}

	fn rename(&self, from: &RelPath, _to: &RelPath) -> io::Result<()> {
		Err(refused(from))
	}

	fn list(&self, dir: Option<&RelPath>) -> io::Result<Vec<String>> {
		self.0.list(dir)
	}

	fn same_entry(&self, a: &RelPath, b: &RelPath) -> io::Result<bool> {
		self.0.same_entry(a, b)
	}

	fn resolve_links_inside_root(&self, path: &RelPath) -> io::Result<Option<RelPath>> {
		self.0.resolve_links_inside_root(path)
	}
}

/// Refuses ast-grep migrations: ast-grep is another program, which a read-only session does not run.
#[derive(Debug)]
struct NoAstGrep;

impl AstGrep for NoAstGrep {
	fn rewrite(&self, _rule: &str, _text: &str) -> Result<Option<String>, MigrateError> {
		Err(MigrateError::Failed(
			"a read-only session does not run it; plan the update with `migrate` set to false to skip the pack's migrations"
				.to_owned(),
		))
	}
}

/// A resolver for the project, with its team policy; an `offline` one, for a read-only session, loads only folders
/// and packs already in the user's cache.
fn resolver(root: PathBuf, engine: &Engine, user: &UserConfig, offline: bool) -> Result<Resolver, RpcError> {
	let resolver = Resolver::for_project(root, engine.config(), user)?.policy(engine.policy()?)?;
	Ok(if offline { resolver.offline() } else { resolver })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LoadPack {
	path: PathBuf,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AddPack {
	source: String,
	/// For a pack from the community directory, the lowest tier to load; Reviewed when unset.
	#[serde(default)]
	tier: Option<Tier>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PieceRef {
	pack: String,
	piece: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CreatePlan {
	pack: String,
	piece: String,
	#[serde(default)]
	inputs: Values,
	#[serde(default)]
	variant: Option<String>,
	#[serde(default)]
	target: Option<RelPath>,
	#[serde(default)]
	force: bool,
	/// Apply wiring steps; `None` uses the user config's `wire`.
	#[serde(default)]
	wire: Option<bool>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UpdatePlan {
	pack: String,
	#[serde(default)]
	source: Option<String>,
	#[serde(default)]
	on_conflict: OnConflict,
	#[serde(default)]
	force: bool,
	#[serde(default = "yes")]
	migrate: bool,
}

fn yes() -> bool {
	true
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct RemovePlan {
	/// `pack/piece`, a piece name or an instance id.
	#[serde(default)]
	target: Option<String>,
	/// The value of the piece's `name` input.
	#[serde(default)]
	name: Option<String>,
	/// Every piece from this pack instead.
	#[serde(default)]
	pack: Option<String>,
	#[serde(default)]
	with_dependents: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Capture {
	pack_dir: RelPath,
	pack: String,
	piece: String,
	files: Vec<RelPath>,
	#[serde(default)]
	example: Option<String>,
	#[serde(default)]
	force: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SelectPlan {
	plan: u64,
	keep: Selection,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PlanRef {
	plan: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Why {
	path: RelPath,
	line: u32,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct Undo {
	#[serde(default)]
	force: bool,
}

impl<W: Write + Send + 'static> Session<W> {
	fn new(
		root: &Path,
		user: UserConfig,
		output: Output<W>,
		read_only: bool,
	) -> Result<Self, cuilo_core::pack::PackError> {
		Ok(Self {
			engine: LazyEngine {
				root: root.to_path_buf(),
				user,
				output,
				read_only,
				engine: None,
			},
			packs: Library::official()?,
			plans: BTreeMap::new(),
			next_plan: 1,
			notes: Vec::new(),
		})
	}

	fn handle(&mut self, line: &str) -> Option<Json> {
		let message: Json = match serde_json::from_str(line) {
			Ok(message) => message,
			Err(error) => {
				return Some(error_response(
					&Json::Null,
					&RpcError::new(PARSE_ERROR, error.to_string()),
				));
			}
		};
		let id = message.get("id").cloned();
		let respond_to = id.clone().unwrap_or(Json::Null);
		let valid = message.get("jsonrpc") == Some(&json!("2.0")) && message.get("method").is_some_and(Json::is_string);
		if !valid {
			return Some(error_response(
				&respond_to,
				&RpcError::new(INVALID_REQUEST, "expected a JSON-RPC 2.0 request object"),
			));
		}
		let method = message["method"].as_str().unwrap_or_default();
		let params = message.get("params").cloned().unwrap_or(Json::Null);

		let result = self.call(method, params);
		let id = id?;
		Some(match result {
			Ok(value) => json!({ "jsonrpc": "2.0", "id": id, "result": value }),
			Err(error) => error_response(&id, &error),
		})
	}

	fn call(&mut self, method: &str, params: Json) -> Result<Json, RpcError> {
		if self.engine.read_only && !READ_ONLY_METHODS.contains(&method) {
			return Err(RpcError::new(
				READ_ONLY,
				format!("`{method}` is not available in a read-only session, which changes nothing"),
			));
		}
		let (result, warnings) = capture_warnings(|| self.dispatch(method, params));
		self.notes.extend(warnings);
		self.with_notes(result)
	}

	/// `result` with the warnings not sent yet as its `notes`, `[{ "message": … }]`: in the result when it is an
	/// object, else in the error's `data`; a result that is not an object leaves them for the next response.
	fn with_notes(&mut self, result: Result<Json, RpcError>) -> Result<Json, RpcError> {
		let carries = match &result {
			Ok(value) => value.is_object(),
			Err(error) => error.data.as_ref().is_none_or(Json::is_object),
		};
		if self.notes.is_empty() || !carries {
			return result;
		}
		let notes = std::mem::take(&mut self.notes)
			.into_iter()
			.map(|message| json!({ "message": message }));
		let add = |object: &mut Json| {
			if let Some(object) = object.as_object_mut() {
				match object.get_mut("notes").and_then(Json::as_array_mut) {
					Some(existing) => existing.extend(notes),
					None => {
						object.insert("notes".to_owned(), Json::Array(notes.collect()));
					}
				}
			}
		};
		match result {
			Ok(mut value) => {
				add(&mut value);
				Ok(value)
			}
			Err(mut error) => {
				add(error.data.get_or_insert_with(|| json!({})));
				Err(error)
			}
		}
	}

	fn dispatch(&mut self, method: &str, params: Json) -> Result<Json, RpcError> {
		match method {
			"project.detect" => to_json(&self.engine.get()?.project()?),
			"pack.add" => {
				let AddPack { source, tier } = parse(params)?;
				self.add_pack(&source, tier)
			}
			"pack.load" => {
				let LoadPack { path } = parse(params)?;
				self.add_pack(&PackSpec::Path(path).to_string(), None)
			}
			"pack.list" => Ok(Json::Array(self.packs.iter().map(pack_summary).collect())),
			"piece.describe" => {
				let PieceRef { pack, piece } = parse(params)?;
				let found = find_pack(&self.packs, &pack)?
					.piece(&piece)
					.ok_or_else(|| RpcError::new(INVALID_PARAMS, format!("no piece `{piece}`")))?;
				to_json(found.manifest())
			}
			"plan.create" => self.create_plan(&parse(params)?),
			"plan.update" => self.update_plan(&parse(params)?),
			"plan.adopt" => self.adopt_plan(&parse(params)?),
			"plan.remove" => self.remove_plan(params),
			"pack.capture" => {
				let Capture {
					pack_dir,
					pack,
					piece,
					files,
					example,
					force,
				} = parse(params)?;
				let plan = self.engine.get()?.plan_capture(&CaptureRequest {
					pack_dir: &pack_dir,
					pack: &pack,
					piece: &piece,
					files: &files,
					example: example.as_deref(),
					force,
				})?;
				self.keep_plan(plan)
			}
			"plan.apply" => {
				let PlanRef { plan } = parse(params)?;
				self.apply_plan(plan)
			}
			"plan.hunks" => {
				let PlanRef { plan } = parse(params)?;
				let plan = self.pending(plan)?;
				Ok(Json::Array(
					plan
						.changes()
						.iter()
						.map(|change| json!({ "path": change.path, "action": change.action, "hunks": change.hunks() }))
						.collect(),
				))
			}
			"plan.select" => {
				let SelectPlan { plan, keep } = parse(params)?;
				let pending = self.pending_mut(plan)?;
				pending
					.select(&keep)
					.map_err(|error| RpcError::new(INVALID_PARAMS, error.to_string()))?;
				Ok(json!({ "plan": plan, "report": to_json(&pending.report())? }))
			}
			"plan.verify" | "plan.installs" => {
				let PlanRef { plan: id } = parse(params)?;
				let plan = self
					.plans
					.get(&id)
					.ok_or_else(|| RpcError::new(INVALID_PARAMS, format!("no pending plan {id}")))?;
				let engine = self.engine.get()?;
				if method == "plan.verify" {
					to_json(&engine.verify(plan)?)
				} else {
					to_json(&engine.installs(plan.dependencies())?)
				}
			}
			"plan.discard" => {
				let PlanRef { plan } = parse(params)?;
				Ok(json!(self.plans.remove(&plan).is_some()))
			}
			"status" => to_json(&self.engine.get()?.status()?),
			"why" => {
				let Why { path, line } = parse(params)?;
				to_json(&self.engine.get()?.why(&path, line, &self.packs)?)
			}
			"history.list" => to_json(&self.engine.get()?.history()?),
			"history.undo" => {
				let Undo { force } = if params.is_null() {
					Undo::default()
				} else {
					parse(params)?
				};
				to_json(&self.engine.get()?.undo(force)?)
			}
			_ => Err(RpcError::new(METHOD_NOT_FOUND, format!("unknown method `{method}`"))),
		}
	}

	/// Applies a pending plan; the transaction comes with the plan's next steps, for the client to relay.
	fn apply_plan(&mut self, id: u64) -> Result<Json, RpcError> {
		let plan = self
			.plans
			.remove(&id)
			.ok_or_else(|| RpcError::new(INVALID_PARAMS, format!("no pending plan {id}")))?;
		let next_steps = plan.next_steps().to_vec();
		let mut applied = to_json(&self.engine.get()?.apply(plan)?)?;
		if !next_steps.is_empty() {
			applied["next_steps"] = json!(next_steps);
		}
		Ok(applied)
	}

	/// Loads the pack at `source`, pinned to the hash the lockfile recorded for that source, and the packs it
	/// requires; refused when the team policy does not allow one of them. The summary lists, as `resolved`, what each
	/// requirement resolved to, as `cuilo pack add` does.
	fn add_pack(&mut self, source: &str, tier: Option<Tier>) -> Result<Json, RpcError> {
		let pack = match listed_source(source) {
			Some(_) => self.resolve_listed(source, tier.unwrap_or(Tier::Reviewed))?,
			None => self.resolve(source, true, None)?,
		};
		let required = self.engine.required(&pack)?;
		let engine = self.engine.get()?;
		let policy = engine.policy()?;
		let namespaces = Namespaces::of(engine.config());
		let violations: Vec<_> = std::iter::once(&pack)
			.chain(&required)
			.flat_map(|pack| policy.check_pack(pack, &namespaces))
			.collect();
		if !violations.is_empty() {
			return Err(EngineError::Policy(PolicyError::Violated(Violations(violations))).into());
		}
		let mut summary = pack_summary(&pack);
		summary["resolved"] = resolved(&pack, &required);
		if let Some((id, _)) = listed_source(source) {
			summary["listing"] = json!({ "id": id.to_string(), "tier": tier.unwrap_or(Tier::Reviewed) });
		}
		self.packs.add(pack);
		for found in required {
			self.packs.add(found);
		}
		Ok(summary)
	}

	/// Loads `source`, a `<namespace>/<pack>` of the community directory, at `tier` or above.
	fn resolve_listed(&mut self, source: &str, tier: Tier) -> Result<Pack, RpcError> {
		let root = self.engine.root.clone();
		let user = self.engine.user.clone();
		let offline = self.engine.read_only;
		let engine = self.engine.get()?;
		Ok(
			resolver(root, engine, &user, offline)?
				.tier(tier)
				.resolve(source, None)?,
		)
	}

	/// Loads `source`; when `pinned`, to the hash the lockfile recorded for that source. Where `cuilo.lock` records that
	/// a GitHub repository attested the version of the pack named `attested`, or of the pinned source, the pack loads
	/// only with an attestation.
	fn resolve(&mut self, source: &str, pinned: bool, attested: Option<&str>) -> Result<Pack, RpcError> {
		let spec: PackSpec = source
			.parse()
			.map_err(|error: cuilo_packs::SpecError| RpcError::new(INVALID_PARAMS, error.to_string()))?;
		let canonical = spec.to_string();
		let root = self.engine.root.clone();
		let user = self.engine.user.clone();
		let offline = self.engine.read_only;
		let engine = self.engine.get()?;
		let lock = engine.lockfile()?;
		let pinned = lock
			.packs
			.iter()
			.find(|pack| pinned && pack.source.as_deref() == Some(canonical.as_str()));
		let kept = pinned.or_else(|| lock.packs.iter().find(|pack| Some(pack.name.as_str()) == attested));
		let mut resolver = resolver(root, engine, &user, offline)?;
		if let Some(record) = kept {
			resolver = resolver.keeping_attestation(record);
		}
		resolver
			.resolve(source, pinned.map(|pack| pack.digest))
			.map_err(|error| {
				let downloads = matches!(error, SourceError::Fetch(_));
				let mut error = RpcError::from(error);
				if offline && downloads {
					error.message += "; this session is read-only, so it loads packs only from folders and the cache";
				}
				error
			})
	}

	fn adopt_plan(&mut self, params: &CreatePlan) -> Result<Json, RpcError> {
		if params.wire.is_some() {
			return Err(RpcError::new(
				INVALID_PARAMS,
				"`wire` is only for plan.create; adopting applies no wiring",
			));
		}
		let pack = find_pack(&self.packs, &params.pack)?;
		let required = self.engine.required(pack)?;
		let plan = self.engine.get()?.plan_adopt(&PieceRequest {
			pack,
			required: &required,
			piece: &params.piece,
			inputs: &params.inputs,
			variant: params.variant.as_deref(),
			target: params.target.as_ref(),
			granted: None,
			force: params.force,
			wire: false,
		})?;
		self.keep_plan(plan)
	}

	fn create_plan(&mut self, params: &CreatePlan) -> Result<Json, RpcError> {
		let pack = find_pack(&self.packs, &params.pack)?;
		let wire = params.wire.unwrap_or(self.engine.user.wire);
		let required = self.engine.required(pack)?;
		let plan = self.engine.get()?.plan(&PieceRequest {
			pack,
			required: &required,
			piece: &params.piece,
			inputs: &params.inputs,
			variant: params.variant.as_deref(),
			target: params.target.as_ref(),
			granted: None,
			force: params.force,
			wire,
		})?;
		self.keep_plan(plan)
	}

	/// Plans updating the project to `source` fetched fresh, or else to the newest loaded version of a pack.
	fn update_plan(&mut self, params: &UpdatePlan) -> Result<Json, RpcError> {
		self.load_pinned(&params.pack)?;
		let fresh = params
			.source
			.as_deref()
			.map(|source| self.resolve(source, false, Some(&params.pack)))
			.transpose()?;
		if let Some(fresh) = &fresh
			&& fresh.manifest().name.as_str() != params.pack
		{
			return Err(RpcError::new(
				INVALID_PARAMS,
				format!(
					"`{}` is pack `{}`, not `{}`",
					fresh.source().unwrap_or_default(),
					fresh.manifest().name,
					params.pack
				),
			));
		}
		let pack = match &fresh {
			Some(fresh) => fresh,
			None => find_pack(&self.packs, &params.pack)?,
		};
		let required = self.engine.required(pack)?;
		let plan = self.engine.get()?.plan_update(
			&UpdateRequest {
				pack,
				required: &required,
				granted: None,
				on_conflict: params.on_conflict,
				force: params.force,
				migrate: params.migrate,
			},
			&self.packs,
		)?;
		self.keep_plan(plan)
	}

	/// Plans removing a piece, one instance of it or every piece from a pack, with the versions the lockfile pins that
	/// are in a folder or the cache loaded first, so what the pieces require is known; nothing is downloaded.
	fn remove_plan(&mut self, params: Json) -> Result<Json, RpcError> {
		let params: RemovePlan = if params.is_null() {
			RemovePlan::default()
		} else {
			parse(params)?
		};
		let target = match (&params.target, &params.pack, &params.name) {
			(Some(piece), None, name) => RemoveTarget::Piece {
				piece,
				name: name.as_deref(),
			},
			(None, Some(pack), None) => RemoveTarget::Pack(pack),
			_ => {
				return Err(RpcError::new(
					INVALID_PARAMS,
					"give either `target`, with `name` if you like, or `pack`",
				));
			}
		};
		self.load_cached_pins()?;
		let plan = self.engine.get()?.plan_remove(
			&RemoveRequest {
				target,
				with_dependents: params.with_dependents,
			},
			&self.packs,
		)?;
		self.keep_plan(plan)
	}

	/// Loads each pack version the lockfile pins that is not loaded yet, from a folder or the cache only; best effort.
	fn load_cached_pins(&mut self) -> Result<(), RpcError> {
		let root = self.engine.root.clone();
		let user = self.engine.user.clone();
		let engine = self.engine.get()?;
		let lock = engine.lockfile()?;
		let resolver = resolver(root, engine, &user, true)?;
		for record in &lock.packs {
			let loaded = self
				.packs
				.versions(record.name.as_str())
				.any(|pack| pack.manifest().version == record.version);
			if !loaded
				&& record.source.is_some()
				&& let Ok(pack) = resolver.resolve_record(record)
			{
				self.packs.add(pack);
			}
		}
		Ok(())
	}

	/// Loads the version the lockfile pins from its source, so originals can be rebuilt; best effort,
	/// since most originals are already cached in the project.
	fn load_pinned(&mut self, name: &str) -> Result<(), RpcError> {
		let root = self.engine.root.clone();
		let user = self.engine.user.clone();
		let offline = self.engine.read_only;
		let engine = self.engine.get()?;
		let lock = engine.lockfile()?;
		let Some(record) = lock.packs.iter().find(|pack| pack.name.as_str() == name) else {
			return Ok(());
		};
		let loaded = self
			.packs
			.versions(name)
			.any(|pack| pack.manifest().version == record.version);
		if !loaded
			&& record.source.is_some()
			&& let Ok(pack) = resolver(root, engine, &user, offline)?.resolve_record(record)
		{
			self.packs.add(pack);
		}
		Ok(())
	}

	fn pending(&self, id: u64) -> Result<&Plan<Validated>, RpcError> {
		self
			.plans
			.get(&id)
			.ok_or_else(|| RpcError::new(INVALID_PARAMS, format!("no pending plan {id}")))
	}

	fn pending_mut(&mut self, id: u64) -> Result<&mut Plan<Validated>, RpcError> {
		self
			.plans
			.get_mut(&id)
			.ok_or_else(|| RpcError::new(INVALID_PARAMS, format!("no pending plan {id}")))
	}

	fn keep_plan(&mut self, plan: Plan<Validated>) -> Result<Json, RpcError> {
		let report = to_json(&plan.report())?;
		let id = self.next_plan;
		self.next_plan += 1;
		self.plans.insert(id, plan);
		Ok(json!({ "plan": id, "report": report }))
	}
}

fn find_pack<'a>(packs: &'a Library, name: &str) -> Result<&'a Pack, RpcError> {
	packs
		.get(name)
		.ok_or_else(|| RpcError::new(INVALID_PARAMS, format!("pack `{name}` is not loaded")))
}

fn pack_summary(pack: &Pack) -> Json {
	let manifest = pack.manifest();
	json!({
		"name": manifest.name,
		"version": manifest.version.to_string(),
		"source": pack.source(),
		"digest": pack.digest(),
		"signer": pack.signer(),
		"attested": pack.attested(),
		"description": manifest.description,
		"permissions": manifest.permissions,
		"pieces": pack.pieces().map(|piece| json!({
			"name": piece.manifest().name,
			"kind": piece.manifest().kind,
			"description": piece.manifest().description,
		})).collect::<Vec<_>>(),
	})
}

/// What each requirement of `pack` and of the packs in `required` resolved to, as `cuilo pack add` lists it: the
/// requiring pack, the requirement, its range and the pack it resolved to.
fn resolved(pack: &Pack, required: &[Pack]) -> Json {
	std::iter::once(pack)
		.chain(required)
		.flat_map(|by| {
			by.manifest().requires.iter().filter_map(move |(reference, range)| {
				let found = required
					.iter()
					.find(|found| found.source().and_then(PackRef::of_source).as_ref() == Some(reference))?;
				Some(json!({ "by": by.manifest().name, "source": reference, "range": range, "pack": pack_summary(found) }))
			})
		})
		.collect()
}

fn parse<T: DeserializeOwned>(params: Json) -> Result<T, RpcError> {
	serde_json::from_value(params).map_err(|error| RpcError::new(INVALID_PARAMS, error.to_string()))
}

fn to_json(value: &impl serde::Serialize) -> Result<Json, RpcError> {
	serde_json::to_value(value).map_err(|error| RpcError::new(ENGINE_ERROR, error.to_string()))
}

fn error_response(id: &Json, error: &RpcError) -> Json {
	let mut body = json!({ "code": error.code, "message": error.message });
	if let Some(data) = &error.data {
		body["data"] = data.clone();
	}
	json!({ "jsonrpc": "2.0", "id": id, "error": body })
}
