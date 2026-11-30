//! Downloading the org policy a project's `cuilo.policy.toml` extends, with the same HTTPS client and credentials
//! as packs.

use std::fmt;
use std::sync::Arc;

use cuilo_core::policy::PolicyFetch;

use crate::transport::{self, Credentials, Fetch};

/// Downloads org policies over HTTPS, sending the user config's credentials for the policy's host only.
#[derive(Clone)]
pub struct PolicyDownload {
	fetch: Arc<dyn Fetch>,
	credentials: Credentials,
}

impl PolicyDownload {
	/// Downloads with `fetch`, such as [`HttpsFetch`](crate::transport::HttpsFetch), and `credentials`.
	#[must_use]
	pub fn new(fetch: Arc<dyn Fetch>, credentials: Credentials) -> Self {
		Self { fetch, credentials }
	}

	/// Over HTTPS with `credentials`; without the `remote` feature, nothing downloads.
	#[must_use]
	pub fn https(credentials: Credentials) -> Self {
		#[cfg(feature = "remote")]
		let fetch: Arc<dyn Fetch> = Arc::new(transport::HttpsFetch::default());
		#[cfg(not(feature = "remote"))]
		let fetch: Arc<dyn Fetch> = Arc::new(transport::Offline);
		Self::new(fetch, credentials)
	}
}

impl fmt::Debug for PolicyDownload {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.debug_struct("PolicyDownload").finish_non_exhaustive()
	}
}

impl PolicyFetch for PolicyDownload {
	fn get(&self, url: &str) -> Result<Vec<u8>, String> {
		let host = transport::host(url).ok_or_else(|| "only HTTPS URLs are downloaded".to_owned())?;
		let headers = self.credentials.headers(&host).map_err(|error| error.to_string())?;
		self.fetch.get(url, &headers).map_err(|error| error.reason)
	}
}

#[cfg(test)]
mod tests {
	use std::collections::BTreeMap;
	use std::sync::Mutex;

	use cuilo_core::workspace::HostAuth;

	use super::*;
	use crate::transport::{FetchError, Header};

	/// Records each URL and the headers sent with it.
	#[derive(Debug, Default)]
	struct Recorded(Mutex<Vec<String>>);

	impl Fetch for Recorded {
		fn get(&self, url: &str, headers: &[Header]) -> Result<Vec<u8>, FetchError> {
			let names: Vec<&str> = headers.iter().map(Header::name).collect();
			if let Ok(mut asked) = self.0.lock() {
				asked.push(format!("{url} {}", names.join(",")));
			}
			Ok(b"schema_version = 1\n".to_vec())
		}
	}

	#[test]
	fn a_download_should_carry_only_its_hosts_credentials() {
		let auth = HostAuth {
			env: "ACME_TOKEN".to_owned(),
			header: "Authorization".to_owned(),
			scheme: "Bearer".to_owned(),
		};
		let credentials = Credentials::new(BTreeMap::from([("policies.acme.dev".to_owned(), auth)]))
			.with_env(|name| (name == "ACME_TOKEN").then(|| "secret".to_owned()));
		let recorded = Arc::new(Recorded::default());
		let download = PolicyDownload::new(recorded.clone(), credentials);

		download.get("https://policies.acme.dev/cuilo.policy.toml").unwrap();
		download.get("https://other.dev/cuilo.policy.toml").unwrap();
		let refused = download.get("http://policies.acme.dev/cuilo.policy.toml");

		assert_eq!(
			*recorded.0.lock().unwrap(),
			[
				"https://policies.acme.dev/cuilo.policy.toml Authorization",
				"https://other.dev/cuilo.policy.toml "
			]
		);
		assert_eq!(refused.unwrap_err(), "only HTTPS URLs are downloaded");
	}
}
