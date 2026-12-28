use super::commands::{COMMANDS, Operation, catalog};

// Where a key press lands in the workbench.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Surface {
    Source,
    Console,
    Terminal,
    Find,
    Other,
}

pub(super) const CTRL: u8 = 1;
pub(super) const ALT: u8 = 2;
pub(super) const SHIFT: u8 = 4;
// Cmd on macOS, the Windows key elsewhere.
pub(super) const META: u8 = 8;

impl Operation {
    fn surfaces(self) -> &'static [Surface] {
        use Surface::*;
        match self {
            Self::Run { .. }
            | Self::CommentLines
            | Self::InsertSection
            | Self::InsertRoxygen
            | Self::ReflowComment
            | Self::ExecuteSection
            | Self::ExecuteToLine
            | Self::ExecuteFromLine
            | Self::ExecuteFunction
            | Self::GoToDefinition
            | Self::FindUsages
            | Self::SourceDocument { .. }
            | Self::SourceFile
            | Self::RenameInScope
            | Self::ExtractFunction
            | Self::ExtractVariable
            | Self::ReformatCode
            | Self::Reindent
            | Self::MoveLines { .. }
            | Self::CopyLinesDown
            | Self::RemoveLine
            | Self::JoinLines
            | Self::JumpToMatching
            | Self::ExpandSelection
            | Self::ShrinkSelection
            | Self::InsertSnippet
            | Self::ToggleBreakpoint
            | Self::ClearBreakpoints
            | Self::Travel { .. } => &[Source],
            Self::GoToFileFunction => &[Source, Console, Find, Other],
            _ if self.report() => &[Source],
            Self::ClearConsole | Self::BlockExternalTerminal => &[Console],
            Self::Tab(_) | Self::FocusSource | Self::Explorer => {
                &[Source, Console, Terminal, Find, Other]
            }
            Self::Find | Self::FindSelection | Self::FindNext { .. } | Self::ReplaceAndFind => {
                &[Source, Find]
            }
            Self::HelpSearch | Self::Button(..) | Self::FindInFiles => {
                &[Source, Console, Find, Other]
            }
            _ => &[Source, Console],
        }
    }
}

#[derive(PartialEq, Eq)]
struct Chord {
    modifiers: u8,
    key: String,
}

fn parse(text: &str, mac: bool) -> Option<Chord> {
    let mut parts = text.split('+');
    let key = parts.next_back()?.to_ascii_lowercase();
    let mut modifiers = 0;
    for part in parts {
        let bit = match part.to_ascii_lowercase().as_str() {
            "ctrl" => CTRL,
            "alt" | "option" => ALT,
            "shift" => SHIFT,
            "cmd" | "meta" | "command" if mac => META,
            _ => return None,
        };
        if modifiers & bit != 0 {
            return None;
        }
        modifiers |= bit;
    }
    // Keep AltGr, plain typing, Save and core editing gestures out of overrides.
    let function = key
        .strip_prefix('f')
        .is_some_and(|n| !n.starts_with('0') && matches!(n.parse::<u8>(), Ok(1..=24)));
    let editing = matches!(modifiers, CTRL | META)
        && matches!(key.as_str(), "s" | "a" | "x" | "c" | "v" | "z" | "y");
    let text_key = matches!(key.as_str(), "-" | "/" | ".")
        || (key.len() == 1 && key.as_bytes()[0].is_ascii_alphanumeric());
    let modified = modifiers & (CTRL | META | ALT) != 0
        && (text_key
            || matches!(
                key.as_str(),
                "enter"
                    | "return"
                    | "pageup"
                    | "pagedown"
                    | "up"
                    | "down"
                    | "arrowup"
                    | "arrowdown"
            ));
    let alt_gr = !mac && text_key && modifiers & (CTRL | ALT) == CTRL | ALT;
    if editing || (!function && !modified) || alt_gr {
        return None;
    }
    Some(Chord {
        modifiers,
        key: match key.as_str() {
            "return" => "enter".into(),
            "up" => "arrowup".into(),
            "down" => "arrowdown".into(),
            _ => key,
        },
    })
}

struct Binding {
    id: &'static str,
    action: Operation,
    chord: Chord,
}

pub(super) struct Keymap(Vec<Binding>);

impl Keymap {
    pub(super) fn resolve(overrides: &[(String, String)], mac: bool) -> Result<Self, String> {
        let mut bindings: Vec<Binding> = Vec::new();
        let mut console_guard = None;
        let mut custom: std::collections::BTreeMap<_, _> = overrides
            .iter()
            .map(|(id, keys)| (id.as_str(), keys.as_str()))
            .collect();
        for (id, windows, macos) in catalog() {
            let keys = custom.remove(id);
            let Some(&(_, action)) = COMMANDS.iter().find(|(name, _)| *name == id) else {
                if keys.is_some() {
                    return Err(format!("RStudio command {id} is not yet mapped in R4VS."));
                }
                continue;
            };
            let default = if mac { macos } else { windows };
            if action == Operation::CommentLines {
                console_guard = Some(Binding {
                    id,
                    action: Operation::BlockExternalTerminal,
                    chord: parse(default, mac).ok_or("Missing Comment Lines shortcut")?,
                });
            }
            let keys = match keys {
                Some(keys) => {
                    if keys.is_empty() {
                        continue;
                    }
                    keys
                }
                None if default == "-" => continue,
                None => default,
            };
            for value in keys.split('|') {
                // Allow the catalog's own Ctrl+Alt letters only when AltGraph is up.
                // User-defined Ctrl+Alt text bindings stay reserved.
                let own =
                    !mac && action.catalog_ctrl_alt() && default.split('|').any(|key| key == value);
                let letter = own.then(|| {
                    value
                        .strip_prefix("Ctrl+Alt+Shift+")
                        .or_else(|| value.strip_prefix("Ctrl+Shift+Alt+"))
                        .map(|key| (key, SHIFT))
                        .or_else(|| value.strip_prefix("Ctrl+Alt+").map(|key| (key, 0)))
                });
                let chord = match letter.flatten() {
                    Some((key, shift))
                        if key.len() == 1 && key.as_bytes()[0].is_ascii_alphanumeric() =>
                    {
                        Some(Chord {
                            modifiers: CTRL | ALT | shift,
                            key: key.to_ascii_lowercase(),
                        })
                    }
                    _ => parse(value, mac),
                }
                .ok_or_else(|| format!("Unsupported or reserved shortcut for {id}: {value}"))?;
                if let Some(other) = bindings.iter().find(|other| {
                    other.chord == chord
                        && other
                            .action
                            .surfaces()
                            .iter()
                            .any(|s| action.surfaces().contains(s))
                }) {
                    return Err(format!("{value} conflicts between {id} and {}.", other.id));
                }
                bindings.push(Binding { id, action, chord });
            }
        }
        if let Some((id, _)) = custom.first_key_value() {
            return Err(format!("Unknown RStudio command {id}."));
        }
        // Only guard the platform default. An explicit Console action takes precedence.
        bindings.extend(console_guard);
        Ok(Self(bindings))
    }

    pub(super) fn lookup(
        &self,
        surface: Surface,
        key: &str,
        code: &str,
        modifiers: u8,
    ) -> Option<Operation> {
        let key = if key == "–" { "-" } else { key };
        let find = |candidate: &str| {
            self.0
                .iter()
                .find(|b| {
                    b.chord.modifiers == modifiers
                        && b.chord.key.eq_ignore_ascii_case(candidate)
                        && b.action.surfaces().contains(&surface)
                })
                .map(|b| b.action)
        };
        find(key)
            .or_else(|| {
                // On US keyboards Shift+/ produces "?", while code is "Slash".
                (code == "Slash" && (modifiers & SHIFT) != 0 && (modifiers & (CTRL | META)) != 0)
                    .then(|| find("/"))
                    .flatten()
            })
            .or_else(|| {
                // macOS Cmd+Option+<letter> reports a composed character in `event.key`.
                // Restrict to META+ALT so Option+digit typing on Danish layouts stays untouched.
                if (modifiers & (META | ALT)) != (META | ALT) {
                    return None;
                }
                let letter = code.strip_prefix("Key")?;
                (letter.len() == 1 && letter.as_bytes()[0].is_ascii_alphabetic())
                    .then(|| find(letter))
                    .flatten()
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn plot_alternatives_and_platform_only_keys_stay_out_of_the_shell() {
        for (mac, primary) in [(true, META), (false, CTRL)] {
            let keys = Keymap::resolve(&[], mac).unwrap();
            for (page, function, button) in [("PageUp", "F11", "prev"), ("PageDown", "F12", "next")]
            {
                let plot = Some(Operation::Button("plots", button));
                assert_eq!(
                    keys.lookup(Surface::Source, page, "", primary | SHIFT),
                    plot
                );
                assert_eq!(
                    keys.lookup(Surface::Console, function, "", primary | ALT),
                    plot
                );
                assert_eq!(
                    keys.lookup(Surface::Terminal, function, "", primary | ALT),
                    None
                );
            }
            assert_eq!(
                keys.lookup(Surface::Other, "F5", "", CTRL),
                (!mac).then_some(Operation::Tab("connections"))
            );
        }
    }

    #[test]
    fn find_keys_work_in_source_and_in_the_bar_on_every_platform() {
        for (mac, next, all) in [(false, ("F3", 0), CTRL), (true, ("g", META), META)] {
            let keys = Keymap::resolve(&[], mac).unwrap();
            for surface in [Surface::Source, Surface::Find] {
                assert_eq!(keys.lookup(surface, "f", "", all), Some(Operation::Find));
                let found = |back| Some(Operation::FindNext { back });
                assert_eq!(keys.lookup(surface, next.0, "", next.1), found(false));
                assert_eq!(
                    keys.lookup(surface, next.0, "", next.1 | SHIFT),
                    found(true)
                );
                let action = keys.lookup(surface, "J", "", all | SHIFT);
                assert_eq!(action, Some(Operation::ReplaceAndFind));
            }
            assert_eq!(keys.lookup(Surface::Other, "f", "", all), None);
            let files = Some(Operation::FindInFiles);
            assert_eq!(keys.lookup(Surface::Console, "F", "", all | SHIFT), files);
            assert_eq!(keys.lookup(Surface::Terminal, "F", "", all | SHIFT), None);
        }
    }

    #[test]
    fn report_commands_keep_rstudio_letters_and_leave_altgr_to_the_user() {
        let keys = Keymap::resolve(&[], false).unwrap();
        for (key, modifiers, action) in [
            ("i", CTRL | ALT, Operation::InsertChunk),
            ("k", CTRL | SHIFT, Operation::Knit),
            ("P", CTRL | ALT | SHIFT, Operation::RunChunksAbove),
            ("n", CTRL | ALT, Operation::RunNextChunk),
            ("r", CTRL | ALT, Operation::RunAllChunks),
            ("PageDown", CTRL, Operation::Section { down: true }),
            ("O", CTRL | SHIFT, Operation::Outline),
            (
                "l",
                ALT,
                Operation::Fold {
                    close: true,
                    all: false,
                },
            ),
            (
                "O",
                ALT | SHIFT,
                Operation::Fold {
                    close: false,
                    all: true,
                },
            ),
        ] {
            assert_eq!(
                keys.lookup(Surface::Source, key, "", modifiers),
                Some(action)
            );
            assert_eq!(keys.lookup(Surface::Console, key, "", modifiers), None);
        }
        let own = [("insertChunk".into(), "Ctrl+Alt+E".into())];
        assert!(Keymap::resolve(&own, false).is_err());

        // macOS Cmd+Option+<letter> reports composed characters in event.key, resolved via code.
        let mac = Keymap::resolve(&[], true).unwrap();
        assert_eq!(
            mac.lookup(Surface::Source, "ç", "KeyC", META | ALT),
            Some(Operation::RunChunk)
        );
        assert_eq!(
            mac.lookup(Surface::Source, "Dead", "KeyI", META | ALT),
            Some(Operation::InsertChunk)
        );
        assert_eq!(
            mac.lookup(Surface::Source, "¬", "KeyL", META | ALT),
            Some(Operation::Fold {
                close: true,
                all: false,
            })
        );
        assert_eq!(
            mac.lookup(Surface::Source, "K", "KeyK", META | SHIFT),
            Some(Operation::Knit)
        );
        // Plain Option without Cmd must never hijack Danish typing via physical key codes.
        assert_eq!(mac.lookup(Surface::Source, "[", "Digit8", ALT), None);
    }

    #[test]
    fn a_source_comment_binding_can_also_clear_the_console() {
        let overrides = [
            ("commentUncomment".into(), "F8".into()),
            ("consoleClear".into(), "F8".into()),
        ];
        let map = Keymap::resolve(&overrides, false).unwrap();
        assert_eq!(
            map.lookup(Surface::Source, "F8", "", 0),
            Some(Operation::CommentLines)
        );
        assert_eq!(
            map.lookup(Surface::Console, "F8", "", 0),
            Some(Operation::ClearConsole)
        );
    }
    #[test]
    fn settings_replace_defaults_and_check_the_final_map() {
        use Operation::*;
        use Surface::*;
        let overrides = [
            ("executeCode".into(), "Ctrl+R|F8".into()),
            ("executeCodeWithoutMovingCursor".into(), "Ctrl+Enter".into()),
            ("consoleClear".into(), "Ctrl+R".into()),
            ("activateFiles".into(), String::new()),
        ];
        let map = Keymap::resolve(&overrides, false).unwrap();
        assert_eq!(
            map.lookup(Source, "r", "", CTRL),
            Some(Run { advance: true })
        );
        assert_eq!(map.lookup(Source, "F8", "", 0), Some(Run { advance: true }));
        assert_eq!(
            map.lookup(Source, "Enter", "", CTRL),
            Some(Run { advance: false })
        );
        assert_eq!(map.lookup(Console, "r", "", CTRL), Some(ClearConsole));
        assert_eq!(map.lookup(Terminal, "5", "", CTRL), None);
        assert_eq!(map.lookup(Source, "Enter", "", ALT), None);
        for invalid in [
            "Ctrl+2",
            "F1",
            "Ctrl+R|ctrl+r",
            "Ctrl+R|",
            "Ctrl+X Ctrl+F",
            "Alt+Ctrl+Q",
            "S",
            "Shift+M",
            "Ctrl+S",
            "Escape",
            "Ctrl+Ctrl+K",
            "Cmd+R",
        ] {
            assert!(
                Keymap::resolve(&[("executeCode".into(), invalid.into())], false).is_err(),
                "{invalid}"
            );
        }
        let mac =
            Keymap::resolve(&[("executeCode".into(), "Cmd+R|Option+F8".into())], true).unwrap();
        assert_eq!(
            mac.lookup(Source, "r", "", META),
            Some(Run { advance: true })
        );
        assert_eq!(
            mac.lookup(Source, "F8", "", ALT),
            Some(Run { advance: true })
        );
    }
    #[test]
    fn shortcuts_follow_each_platform_exactly() {
        use Operation::*;
        use Surface::*;
        let shortcut = |surface, key: &str, mods, mac| {
            Keymap::resolve(&[], mac)
                .unwrap()
                .lookup(surface, key, "", mods)
        };
        let (win, mac) = (false, true);
        assert_eq!(
            shortcut(Source, "Enter", CTRL, win),
            Some(Run { advance: true })
        );
        assert_eq!(
            shortcut(Source, "Enter", META, mac),
            Some(Run { advance: true })
        );
        // Ctrl and Cmd are never swapped, and extra modifiers or AltGr match nothing.
        assert_eq!(shortcut(Source, "Enter", CTRL, mac), None);
        assert_eq!(shortcut(Source, "Enter", META, win), None);
        for (platform, primary) in [(mac, META), (win, CTRL)] {
            assert_eq!(
                shortcut(Source, "Enter", primary | SHIFT, platform),
                Some(RunChunk)
            );
            assert_eq!(
                shortcut(Source, "c", primary | ALT, platform),
                Some(RunChunk)
            );
            assert_eq!(shortcut(Console, "c", primary | ALT, platform), None);
        }
        assert_eq!(shortcut(Source, "M", META | SHIFT, mac), Some(InsertPipe));
        assert_eq!(shortcut(Console, "M", CTRL | SHIFT, mac), None);
        assert_eq!(shortcut(Console, "–", ALT, mac), Some(InsertAssignment));
        assert_eq!(shortcut(Source, "-", CTRL | ALT, win), None);
        assert_eq!(shortcut(Other, "2", CTRL | ALT, win), None);
        // Panes stay on Ctrl on macOS and work from any surface; editor keys do not.
        assert_eq!(shortcut(Other, "8", CTRL, mac), Some(Tab("environment")));
        assert_eq!(shortcut(Other, "8", META, mac), None);
        assert_eq!(shortcut(Source, "l", CTRL, win), None);
        assert_eq!(shortcut(Console, "Enter", CTRL, win), None);
        for (mac, primary, other) in [(true, META, CTRL), (false, CTRL, META)] {
            assert_eq!(
                shortcut(Console, "C", primary | SHIFT, mac),
                Some(BlockExternalTerminal)
            );
            assert_eq!(shortcut(Console, "C", other | SHIFT, mac), None);
        }
        assert_eq!(shortcut(Other, "F1", 0, win), None);
        // The shell keeps its keys, except moving between panes.
        assert_eq!(shortcut(Terminal, "2", CTRL, win), Some(Tab("console")));
        assert_eq!(shortcut(Terminal, "l", CTRL, win), None);
        assert_eq!(shortcut(Terminal, "c", CTRL | SHIFT, win), None);
    }

    #[test]
    fn source_code_commands_match_rstudio_shortcuts_and_stay_in_source() {
        use Operation::*;
        use Surface::*;
        let win = Keymap::resolve(&[], false).unwrap();
        let mac = Keymap::resolve(&[], true).unwrap();
        for (key, code, mods, expected) in [
            ("R", "KeyR", CTRL | SHIFT, InsertSection),
            ("R", "KeyR", CTRL | SHIFT | ALT, InsertRoxygen),
            ("/", "Digit7", CTRL | SHIFT, ReflowComment),
            ("?", "Slash", CTRL | SHIFT, ReflowComment),
            ("t", "KeyT", CTRL | ALT, ExecuteSection),
            ("b", "KeyB", CTRL | ALT, ExecuteToLine),
            ("e", "KeyE", CTRL | ALT, ExecuteFromLine),
            ("f", "KeyF", CTRL | ALT, ExecuteFunction),
            ("F2", "F2", 0, GoToDefinition),
            ("M", "KeyM", CTRL | ALT | SHIFT, RenameInScope),
            ("x", "KeyX", CTRL | ALT, ExtractFunction),
            ("v", "KeyV", CTRL | ALT, ExtractVariable),
            ("A", "KeyA", CTRL | SHIFT, ReformatCode),
            ("i", "KeyI", CTRL, Reindent),
            (".", "Period", CTRL, GoToFileFunction),
            ("u", "KeyU", CTRL | ALT, FindUsages),
            ("S", "KeyS", CTRL | SHIFT, SourceDocument { echo: false }),
            ("g", "KeyG", CTRL | ALT, SourceFile),
            ("ArrowUp", "ArrowUp", ALT, MoveLines { down: false }),
            ("ArrowDown", "ArrowDown", ALT, MoveLines { down: true }),
            ("ArrowDown", "ArrowDown", SHIFT | ALT, CopyLinesDown),
            ("d", "KeyD", CTRL, RemoveLine),
            ("p", "KeyP", CTRL, JumpToMatching),
            ("ArrowUp", "ArrowUp", CTRL | SHIFT, ExpandSelection),
            ("ArrowDown", "ArrowDown", CTRL | SHIFT, ShrinkSelection),
            ("F9", "F9", SHIFT, ToggleBreakpoint),
        ] {
            assert_eq!(
                win.lookup(Source, key, code, mods),
                Some(expected),
                "win {key}/{code}"
            );
            if expected != GoToFileFunction {
                assert_eq!(win.lookup(Console, key, code, mods), None);
            }
            assert_eq!(win.lookup(Terminal, key, code, mods), None);
        }
        for (key, code, mods, expected) in [
            ("R", "KeyR", META | SHIFT, InsertSection),
            ("R", "KeyR", CTRL | SHIFT, InsertSection),
            ("‰", "KeyR", META | SHIFT | ALT, InsertRoxygen),
            ("?", "Slash", CTRL | SHIFT, ReflowComment),
            ("†", "KeyT", META | ALT, ExecuteSection),
            ("∫", "KeyB", META | ALT, ExecuteToLine),
            ("Dead", "KeyE", META | ALT, ExecuteFromLine),
            ("ƒ", "KeyF", META | ALT, ExecuteFunction),
            ("F2", "F2", 0, GoToDefinition),
            ("Â", "KeyM", META | ALT | SHIFT, RenameInScope),
            ("≈", "KeyX", META | ALT, ExtractFunction),
            ("√", "KeyV", META | ALT, ExtractVariable),
            ("A", "KeyA", META | SHIFT, ReformatCode),
            ("i", "KeyI", META, Reindent),
        ] {
            assert_eq!(
                mac.lookup(Source, key, code, mods),
                Some(expected),
                "mac {key}/{code}"
            );
            assert_eq!(mac.lookup(Console, key, code, mods), None);
            assert_eq!(mac.lookup(Terminal, key, code, mods), None);
        }
        // User-defined Ctrl+Alt text overrides stay blocked on Windows/Linux.
        assert!(
            Keymap::resolve(
                &[("executeCurrentSection".into(), "Ctrl+Alt+Z".into())],
                false
            )
            .is_err()
        );
    }
}
