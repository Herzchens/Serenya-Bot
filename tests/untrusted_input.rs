//! Property tests: untrusted command text never panics or over-allocates.

use proptest::prelude::*;
use serenya::commands::invocation::{parse_prefix, tokenize};
use serenya::commands::registry::prefix_words;
use serenya::domain::input::{Unit, parse_compact_time, parse_positions};
use serenya::ui::reply::{Reply, escape};

proptest! {
    #![proptest_config(ProptestConfig::with_cases(2048))]

    #[test]
    fn prefix_parser_is_total(text in r"\PC{0,200}") {
        let words = prefix_words().map_err(TestCaseError::fail)?;
        let _ = tokenize(&text);
        let _ = parse_prefix(&words, &text, None);
    }

    #[test]
    fn command_shaped_input_is_total(
        head in "(p|seek|r|pl|filter|steer|sleep|history|lp|join)",
        tail in r#"[ 0-9a-z<@>"=,.\-]{0,80}"#,
    ) {
        let words = prefix_words().map_err(TestCaseError::fail)?;
        let _ = parse_prefix(&words, &format!("{head} {tail}"), None);
    }

    #[test]
    fn numeric_parsers_are_bounded(text in r"[0-9hms,\- ]{0,60}", max in 0usize..2000) {
        let _ = parse_compact_time(&text, Unit::Second);
        if let Ok(positions) = parse_positions(&text, max) {
            prop_assert!(positions.len() <= max);
            prop_assert!(positions.iter().all(|p| (1..=max).contains(p)));
        }
    }

    #[test]
    fn rendering_untrusted_text_respects_limits(text in r"\PC{0,6000}") {
        let reply = Reply::info(escape(&text));
        prop_assert!(reply.body.chars().count() <= 4096);
    }
}
