use super::commands::{COMMANDS, Operation, catalog};

// Where a key press lands in the workbench.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Surface {
    Source,
    Console,
    Terminal,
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
            Self::Run { .. } | Self::CommentLines => &[Source],
            Self::ClearConsole | Self::BlockExternalTerminal => &[Console],
            Self::Tab(_) | Self::FocusSource | Self::Explorer => {
                &[Source, Console, Terminal, Other]
            }
            Self::HelpSearch | Self::Button(..) | Self::RefreshPackages => {
                &[Source, Console, Other]
            }
            Self::InsertPipe | Self::InsertAssignment | Self::Help | Self::SwitchEditor => {
                &[Source, Console]
            }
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
    // Keep AltGr, plain typing, Save and core editing gestures out of imports.
    let function = key
        .strip_prefix('f')
        .is_some_and(|n| !n.starts_with('0') && matches!(n.parse::<u8>(), Ok(1..=24)));
    let editing = matches!(modifiers, CTRL | META)
        && matches!(key.as_str(), "s" | "a" | "x" | "c" | "v" | "z" | "y");
    let text_key = key == "-" || (key.len() == 1 && key.as_bytes()[0].is_ascii_alphanumeric());
    let modified = modifiers & (CTRL | META | ALT) != 0
        && (text_key || matches!(key.as_str(), "enter" | "return" | "pageup" | "pagedown"));
    let alt_gr = !mac && text_key && modifiers & (CTRL | ALT) == CTRL | ALT;
    if editing || (!function && !modified) || alt_gr {
        return None;
    }
    Some(Chord {
        modifiers,
        key: if key == "return" { "enter".into() } else { key },
    })
}

struct Binding {
    id: &'static str,
    action: Operation,
    chord: Chord,
}

#[derive(Default)]
pub(super) struct Keymap(Vec<Binding>);

#[derive(Default)]
pub(super) struct Review {
    pub accepted: Vec<&'static str>,
    pub unmapped: Vec<&'static str>,
}

impl Keymap {
    pub(super) fn resolve(
        overrides: &[(String, String)],
        mac: bool,
    ) -> Result<(Self, Review), String> {
        let mut bindings: Vec<Binding> = Vec::new();
        let mut report = Review::default();
        let mut console_guard = None;
        let custom: std::collections::BTreeMap<_, _> = overrides
            .iter()
            .map(|(id, keys)| (id.as_str(), keys.as_str()))
            .collect();
        for (id, windows, macos) in catalog() {
            let keys = custom.get(id);
            let Some(&(_, action)) = COMMANDS.iter().find(|(name, _)| *name == id) else {
                if keys.is_some() {
                    report.unmapped.push(id);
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
                Some(&keys) => {
                    report.accepted.push(id);
                    if keys.is_empty() {
                        continue;
                    }
                    keys
                }
                None if default == "-" => continue,
                None => default,
            };
            for value in keys.split('|') {
                let chord = parse(value, mac)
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
        // Only guard the platform default. An explicit Console action takes precedence.
        bindings.extend(console_guard);
        Ok((Self(bindings), report))
    }

    pub(super) fn lookup(&self, surface: Surface, key: &str, modifiers: u8) -> Option<Operation> {
        let key = if key == "–" { "-" } else { key };
        self.0
            .iter()
            .find(|b| {
                b.chord.modifiers == modifiers
                    && b.chord.key.eq_ignore_ascii_case(key)
                    && b.action.surfaces().contains(&surface)
            })
            .map(|b| b.action)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn plot_alternatives_and_platform_only_keys_stay_out_of_the_shell() {
        for (mac, primary) in [(true, META), (false, CTRL)] {
            let (keys, _) = Keymap::resolve(&[], mac).unwrap();
            for (page, function, button) in [("PageUp", "F11", "prev"), ("PageDown", "F12", "next")]
            {
                let plot = Some(Operation::Button("plots", button));
                assert_eq!(keys.lookup(Surface::Source, page, primary | SHIFT), plot);
                assert_eq!(keys.lookup(Surface::Console, function, primary | ALT), plot);
                assert_eq!(
                    keys.lookup(Surface::Terminal, function, primary | ALT),
                    None
                );
            }
            assert_eq!(
                keys.lookup(Surface::Other, "F5", CTRL),
                (!mac).then_some(Operation::Tab("connections"))
            );
        }
    }

    #[test]
    fn a_source_comment_binding_can_also_clear_the_console() {
        let overrides = [
            ("commentUncomment".into(), "F8".into()),
            ("consoleClear".into(), "F8".into()),
        ];
        let (map, _) = Keymap::resolve(&overrides, false).unwrap();
        assert_eq!(
            map.lookup(Surface::Source, "F8", 0),
            Some(Operation::CommentLines)
        );
        assert_eq!(
            map.lookup(Surface::Console, "F8", 0),
            Some(Operation::ClearConsole)
        );
    }
    #[test]
    fn import_replaces_defaults_and_checks_the_final_map() {
        use Operation::*;
        use Surface::*;
        let overrides = [
            ("executeCode".into(), "Ctrl+R|F8".into()),
            ("executeCodeWithoutMovingCursor".into(), "Ctrl+Enter".into()),
            ("consoleClear".into(), "Ctrl+R".into()),
            ("activateFiles".into(), String::new()),
            ("unavailable".into(), "Ctrl+R".into()),
        ];
        let (map, ids) = Keymap::resolve(&overrides, false).unwrap();
        assert_eq!(ids.accepted.len(), 4);
        assert_eq!(map.lookup(Source, "r", CTRL), Some(Run { advance: true }));
        assert_eq!(map.lookup(Source, "F8", 0), Some(Run { advance: true }));
        assert_eq!(
            map.lookup(Source, "Enter", CTRL),
            Some(Run { advance: false })
        );
        assert_eq!(map.lookup(Console, "r", CTRL), Some(ClearConsole));
        assert_eq!(map.lookup(Terminal, "5", CTRL), None);
        assert_eq!(map.lookup(Source, "Enter", ALT), None);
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
        let (mac, _) =
            Keymap::resolve(&[("executeCode".into(), "Cmd+R|Option+F8".into())], true).unwrap();
        assert_eq!(mac.lookup(Source, "r", META), Some(Run { advance: true }));
        assert_eq!(mac.lookup(Source, "F8", ALT), Some(Run { advance: true }));
    }
    #[test]
    fn shortcuts_follow_each_platform_exactly() {
        use Operation::*;
        use Surface::*;
        let shortcut = |surface, key: &str, mods, mac| {
            Keymap::resolve(&[], mac)
                .unwrap()
                .0
                .lookup(surface, key, mods)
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
        assert_eq!(shortcut(Source, "Enter", CTRL | SHIFT, win), None);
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
}
