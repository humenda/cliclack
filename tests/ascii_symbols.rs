//! Runs in its own process, as the symbol form is global state.

use cliclack::{set_ascii_symbols, Theme, ThemeState};
use console::strip_ansi_codes;

struct DefaultTheme;

impl Theme for DefaultTheme {}

#[test]
fn ascii_symbols_distinguish_the_item_states() {
    set_ascii_symbols(true);
    let item = |selected, active| {
        let line = DefaultTheme.format_multiselect_item(
            &ThemeState::Active,
            selected,
            active,
            "label",
            "",
        );
        strip_ansi_codes(&line).into_owned()
    };

    assert_eq!(item(true, false), "|  [+] label \n");
    assert_eq!(item(false, false), "|  [ ] label \n");
    assert_eq!(item(true, true), "|  [+] label \n");
    assert_eq!(item(false, true), "|  [•] label \n");

    let confirm = DefaultTheme.format_confirm(&ThemeState::Active, false);
    let confirm = strip_ansi_codes(&confirm);
    assert!(confirm.contains("> No"));
    assert!(!confirm.contains("> Yes"));
}
