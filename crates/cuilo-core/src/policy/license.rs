//! `packs.licenses`: SPDX expressions in `pack.toml` checked against the licenses a policy allows.

use spdx::error::Reason;
use spdx::{Expression, Licensee, ParseMode};

/// One license a policy allows, as written and parsed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Allowed {
	/// The entry as written, e.g. `Apache-2.0 WITH LLVM-exception`.
	pub text: String,
	licensee: Licensee,
}

/// What a policy's allowed licenses make of a pack's `license`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Verdict {
	/// Enough of the expression is allowed.
	Allowed,
	/// The pack names no license.
	Missing,
	/// The license is not an SPDX expression; holds why.
	Invalid(String),
	/// The expression needs licenses the policy does not allow; holds them.
	Denied(Vec<String>),
}

impl Allowed {
	/// Reads one entry: a license identifier from the SPDX list or a `LicenseRef-`, optionally `WITH` an exception.
	pub(crate) fn parse(entry: &str) -> Result<Self, String> {
		let shown = entry.escape_debug();
		let text = entry.trim();
		let upper = text.to_ascii_uppercase();
		if [" OR ", " AND ", "(", ")"]
			.iter()
			.any(|operator| upper.contains(operator))
		{
			return Err(format!("`{shown}` is not one license; list each license on its own"));
		}
		Licensee::parse(text)
			.map(|licensee| Self {
				text: text.to_owned(),
				licensee,
			})
			.map_err(|_| format!("`{shown}` is not an SPDX license identifier, such as `MIT` or `Apache-2.0`"))
	}

	/// Whether both entries name the same license, with the same exception.
	pub(crate) fn same(&self, other: &Self) -> bool {
		self.licensee == other.licensee
	}
}

/// SPDX's lenient reading without its guesses for names that are no identifier, such as `apache` for `Apache-2.0`,
/// so a suggestion never changes which license an expression names.
const EXACT_NAMES: ParseMode = ParseMode {
	allow_imprecise_license_names: false,
	..ParseMode::LAX
};

/// Checks that `license` is an SPDX license expression as policies read it, strictly: identifiers written as the SPDX
/// license list writes them and not deprecated, `LicenseRef-` names, and `AND`, `OR`, `WITH` and parentheses. The
/// error says what is wrong and, when the expression only uses an old spelling, how SPDX writes it now.
pub fn check_expression(license: &str) -> Result<(), String> {
	let Err(error) = Expression::parse(license) else {
		return Ok(());
	};
	let term = license
		.get(error.span.clone())
		.unwrap_or_default()
		.trim()
		.escape_debug()
		.to_string();
	let reason = match error.reason {
		Reason::UnknownLicense | Reason::UnknownTerm => {
			format!("`{term}` is not a license identifier, as the SPDX license list writes them")
		}
		Reason::UnknownException => format!("`{term}` is not an exception of the SPDX license list"),
		Reason::DeprecatedLicenseId => format!("`{term}` is deprecated in the SPDX license list"),
		Reason::Empty => "it is empty".to_owned(),
		reason => {
			let reason = reason.to_string();
			let reason = reason.strip_suffix(" here").unwrap_or(&reason);
			if term.is_empty() {
				format!("{reason} at the end")
			} else {
				format!("{reason} at `{term}`")
			}
		}
	};
	let meant = Expression::parse_mode(license, EXACT_NAMES)
		.ok()
		.and_then(|_| Expression::canonicalize(license).ok().flatten())
		.filter(|meant| Expression::parse(meant).is_ok());
	Err(match meant {
		Some(meant) => format!("{reason}; did you mean `{}`?", meant.escape_debug()),
		None => reason,
	})
}

/// Checks the SPDX expression `license` against `allowed`: `OR` needs one side allowed, `AND` both, and `WITH` an
/// exception needs that license with that exception listed.
pub(crate) fn evaluate(license: Option<&str>, allowed: &[Allowed]) -> Verdict {
	let Some(license) = license.map(str::trim).filter(|license| !license.is_empty()) else {
		return Verdict::Missing;
	};
	let expression = match Expression::parse(license) {
		Ok(expression) => expression,
		Err(error) => return Verdict::Invalid(error.reason.to_string()),
	};
	match expression.evaluate_with_failures(|requirement| allowed.iter().any(|one| one.licensee.satisfies(requirement))) {
		Ok(()) => Verdict::Allowed,
		Err(failures) => {
			let mut denied: Vec<String> = failures.iter().map(|failure| failure.req.to_string()).collect();
			denied.dedup();
			Verdict::Denied(denied)
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	fn verdict(license: &str, allowed: &[&str]) -> Verdict {
		let allowed: Vec<Allowed> = allowed.iter().map(|one| Allowed::parse(one).unwrap()).collect();
		evaluate(Some(license), &allowed)
	}

	fn denied(licenses: &[&str]) -> Verdict {
		Verdict::Denied(licenses.iter().map(|one| (*one).to_owned()).collect())
	}

	#[test]
	fn or_should_pass_when_either_side_is_allowed() {
		assert_eq!(verdict("MIT OR Apache-2.0", &["MIT"]), Verdict::Allowed);
		assert_eq!(verdict("MIT OR Apache-2.0", &["Apache-2.0"]), Verdict::Allowed);
		assert_eq!(
			verdict("MIT OR Apache-2.0", &["BSD-3-Clause"]),
			denied(&["MIT", "Apache-2.0"])
		);
	}

	#[test]
	fn and_should_need_both_sides() {
		assert_eq!(verdict("MIT AND Apache-2.0", &["MIT", "Apache-2.0"]), Verdict::Allowed);
		assert_eq!(verdict("MIT AND GPL-3.0-only", &["MIT"]), denied(&["GPL-3.0-only"]));
		assert_eq!(
			verdict("(MIT OR GPL-3.0-only) AND Zlib", &["MIT", "Zlib"]),
			Verdict::Allowed
		);
		assert_eq!(
			verdict("(MIT AND Zlib) OR GPL-3.0-only", &["MIT"]),
			denied(&["Zlib", "GPL-3.0-only"])
		);
	}

	#[test]
	fn an_exception_should_need_its_own_entry() {
		assert_eq!(
			verdict("Apache-2.0 WITH LLVM-exception", &["Apache-2.0 WITH LLVM-exception"]),
			Verdict::Allowed
		);
		assert_eq!(
			verdict("Apache-2.0 WITH LLVM-exception", &["Apache-2.0"]),
			denied(&["Apache-2.0 WITH LLVM-exception"])
		);
		assert_eq!(
			verdict("Apache-2.0", &["Apache-2.0 WITH LLVM-exception"]),
			denied(&["Apache-2.0"])
		);
	}

	#[test]
	fn or_later_should_follow_spdx() {
		assert_eq!(verdict("GPL-2.0-or-later", &["GPL-2.0-or-later"]), Verdict::Allowed);
		assert_eq!(
			verdict("GPL-2.0-only", &["GPL-2.0-or-later"]),
			denied(&["GPL-2.0-only"])
		);
		assert_eq!(verdict("Apache-1.0+", &["Apache-2.0"]), Verdict::Allowed);
	}

	#[test]
	fn license_refs_should_match_exactly() {
		assert_eq!(
			verdict("LicenseRef-Acme-Internal", &["LicenseRef-Acme-Internal"]),
			Verdict::Allowed
		);
		assert_eq!(
			verdict("LicenseRef-Other", &["LicenseRef-Acme-Internal"]),
			denied(&["LicenseRef-Other"])
		);
	}

	#[test]
	fn missing_and_invalid_licenses_should_say_so() {
		let mit = [Allowed::parse("MIT").unwrap()];

		assert_eq!(evaluate(None, &mit), Verdict::Missing);
		assert_eq!(evaluate(Some("  "), &mit), Verdict::Missing);
		assert_eq!(
			evaluate(Some("MIT/Apache-2.0"), &mit),
			Verdict::Invalid("invalid character(s)".to_owned())
		);
		assert_eq!(
			evaluate(Some("Apache 2"), &mit),
			Verdict::Invalid("unknown term".to_owned())
		);
		assert_eq!(
			evaluate(Some("MIT AND"), &mit),
			Verdict::Invalid("expected one of `<license>`, `(` here".to_owned())
		);
	}

	#[test]
	fn check_expression_should_accept_what_spdx_lists() {
		for license in [
			"MIT",
			"MIT or Apache-2.0",
			"(MIT AND BSD-3-Clause) OR GPL-2.0-or-later",
			"Apache-2.0 WITH LLVM-exception",
			"Apache-1.0+",
			"LicenseRef-Acme-Internal",
		] {
			assert_eq!(check_expression(license), Ok(()), "{license}");
		}
	}

	#[test]
	fn check_expression_should_say_what_is_wrong_and_how_spdx_writes_it() {
		let error = |license: &str| check_expression(license).unwrap_err();

		assert_eq!(
			error("GPL-2.0"),
			"`GPL-2.0` is deprecated in the SPDX license list; did you mean `GPL-2.0-only`?"
		);
		assert_eq!(
			error("MIT OR GPL-3.0+"),
			"`GPL-3.0` is deprecated in the SPDX license list; did you mean `MIT OR GPL-3.0-or-later`?"
		);
		assert_eq!(
			error("MIT/Apache-2.0"),
			"invalid character(s) at `/Apache-2.0`; did you mean `MIT OR Apache-2.0`?"
		);
		assert_eq!(
			error("mit"),
			"`mit` is not a license identifier, as the SPDX license list writes them"
		);
		assert_eq!(
			error("the MIT license"),
			"`the` is not a license identifier, as the SPDX license list writes them"
		);
		assert_eq!(
			error("gnu gpl v2"),
			"`gnu` is not a license identifier, as the SPDX license list writes them"
		);
		assert_eq!(error("MIT AND"), "expected one of `<license>`, `(` at the end");
		assert_eq!(error("(MIT"), "unclosed parens at `(`");
		assert_eq!(error(""), "it is empty");
	}
}
