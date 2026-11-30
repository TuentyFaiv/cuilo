//! The user's locale, from the environment.

use cuilo_core::model::Locale;

/// The variables that name the language of messages, in the order POSIX gives them precedence.
const VARIABLES: [&str; 3] = ["LC_ALL", "LC_MESSAGES", "LANG"];

/// The locale the first of `LC_ALL`, `LC_MESSAGES` and `LANG` that `var` gives a value names, e.g. `es-mx` for
/// `es_MX.UTF-8`; `None` for `C` and `POSIX`, or when none is set.
pub fn user_locale(var: impl Fn(&str) -> Option<String>) -> Option<Locale> {
	VARIABLES
		.iter()
		.find_map(|name| var(name).filter(|value| !value.is_empty()))
		.and_then(|value| Locale::from_posix(&value))
}

#[cfg(test)]
mod tests {
	use super::*;

	fn locale(env: &[(&str, &str)]) -> Option<String> {
		let var = |name: &str| {
			env
				.iter()
				.find(|(key, _)| *key == name)
				.map(|(_, value)| (*value).to_owned())
		};
		user_locale(var).map(|locale| locale.to_string())
	}

	#[test]
	fn user_locale_should_read_posix_settings_as_language_tags() {
		assert_eq!(locale(&[("LANG", "es_MX.UTF-8")]).as_deref(), Some("es-mx"));
		assert_eq!(locale(&[("LANG", "pt_BR@latin")]).as_deref(), Some("pt-br"));
		assert_eq!(locale(&[("LANG", "es")]).as_deref(), Some("es"));
	}

	#[test]
	fn user_locale_should_take_lc_all_then_lc_messages_then_lang() {
		let all = [
			("LC_ALL", "es_MX.UTF-8"),
			("LC_MESSAGES", "fr_FR.UTF-8"),
			("LANG", "de_DE.UTF-8"),
		];

		assert_eq!(locale(&all).as_deref(), Some("es-mx"));
		assert_eq!(locale(&all[1..]).as_deref(), Some("fr-fr"));
		assert_eq!(
			locale(&[("LC_ALL", ""), ("LANG", "es_MX.UTF-8")]).as_deref(),
			Some("es-mx")
		);
	}

	#[test]
	fn user_locale_should_be_english_for_c_posix_and_nothing() {
		assert_eq!(locale(&[("LC_ALL", "C"), ("LANG", "es_MX.UTF-8")]), None);
		assert_eq!(locale(&[("LANG", "C.UTF-8")]), None);
		assert_eq!(locale(&[("LANG", "POSIX")]), None);
		assert_eq!(locale(&[]), None);
	}
}
