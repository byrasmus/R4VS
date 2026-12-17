// Where a key press lands in the workbench.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Surface {
    Source,
    Console,
    Terminal,
    Other,
}

// What an RStudio profile shortcut does. Pane names are the workbench pane ids.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Hotkey {
    Run { advance: bool },
    InsertAssignment,
    InsertPipe,
    CommentLines,
    BlockExternalTerminal,
    Help,
    ClearConsole,
    ShowTerminal,
    Pane(&'static str),
}

pub(super) const CTRL: u8 = 1;
pub(super) const ALT: u8 = 2;
pub(super) const SHIFT: u8 = 4;
// Cmd on macOS, the Windows key elsewhere.
pub(super) const META: u8 = 8;

impl Hotkey {
    fn command(id: &str) -> Option<Self> {
        Some(match id {
            "executeCode" => Self::Run { advance: true },
            "executeCodeWithoutMovingCursor" => Self::Run { advance: false },
            "insertAssignmentOperator" => Self::InsertAssignment,
            "insertPipeOperator" => Self::InsertPipe,
            "commentUncomment" => Self::CommentLines,
            "consoleClear" => Self::ClearConsole,
            "activateTerminal" => Self::ShowTerminal,
            "activateSource" => Self::Pane("source"),
            "activateConsole" => Self::Pane("console"),
            "activateHelp" => Self::Pane("help"),
            "activateHistory" => Self::Pane("history"),
            "activateFiles" => Self::Pane("explorer"),
            "activatePlots" => Self::Pane("plots"),
            "activatePackages" => Self::Pane("packages"),
            "activateEnvironment" => Self::Pane("environment"),
            "activateViewer" => Self::Pane("viewer"),
            _ => return None,
        })
    }

    fn surfaces(self) -> &'static [Surface] {
        use Surface::*;
        match self {
            Self::Run { .. } | Self::CommentLines => &[Source],
            Self::ClearConsole | Self::BlockExternalTerminal => &[Console],
            Self::Pane(_) | Self::ShowTerminal => &[Source, Console, Terminal, Other],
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
    // Keep AltGr, plain typing, Save and core editing gestures out of imports.
    let function = key
        .strip_prefix('f')
        .is_some_and(|n| !n.starts_with('0') && matches!(n.parse::<u8>(), Ok(1..=24)));
    let editing = matches!(modifiers, CTRL | META)
        && matches!(key.as_str(), "s" | "a" | "x" | "c" | "v" | "z" | "y");
    let modified = modifiers & (CTRL | META | ALT) != 0
        && (matches!(key.as_str(), "-" | "enter" | "return")
            || (key.len() == 1 && key.as_bytes()[0].is_ascii_alphanumeric()));
    if editing || (!function && !modified) || (!mac && modifiers & (CTRL | ALT) == CTRL | ALT) {
        return None;
    }
    Some(Chord {
        modifiers,
        key: if key == "return" { "enter".into() } else { key },
    })
}

struct Binding {
    id: &'static str,
    action: Hotkey,
    chord: Chord,
}

#[derive(Default)]
pub(super) struct Keymap(Vec<Binding>);

impl Keymap {
    pub(super) fn resolve(
        overrides: &[(String, String)],
        mac: bool,
    ) -> Result<(Self, Vec<&'static str>), String> {
        // F1 has no command ID in RStudio's shortcut declarations.
        let mut bindings = vec![Binding {
            id: "F1",
            action: Hotkey::Help,
            chord: Chord {
                modifiers: 0,
                key: "f1".into(),
            },
        }];
        let mut accepted = Vec::new();
        let mut console_guard = None;
        for line in include_str!("shortcuts.txt").lines() {
            let mut fields = line.split_whitespace();
            let id = fields.next().ok_or("Missing shortcut command")?;
            let action = Hotkey::command(id).ok_or_else(|| format!("Unknown default {id}"))?;
            let default = fields
                .nth(usize::from(mac))
                .ok_or("Missing default shortcut")?;
            if action == Hotkey::CommentLines {
                console_guard = Some(Binding {
                    id,
                    action: Hotkey::BlockExternalTerminal,
                    chord: parse(default, mac).ok_or("Missing Comment Lines shortcut")?,
                });
            }
            let keys = match overrides.iter().find(|(name, _)| name == id) {
                Some((_, keys)) => {
                    accepted.push(id);
                    if keys.is_empty() {
                        continue;
                    }
                    keys.as_str()
                }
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
        Ok((Self(bindings), accepted))
    }

    pub(super) fn lookup(&self, surface: Surface, key: &str, modifiers: u8) -> Option<Hotkey> {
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
    fn a_source_comment_binding_can_also_clear_the_console() {
        let overrides = [
            ("commentUncomment".into(), "F8".into()),
            ("consoleClear".into(), "F8".into()),
        ];
        let (map, _) = Keymap::resolve(&overrides, false).unwrap();
        assert_eq!(
            map.lookup(Surface::Source, "F8", 0),
            Some(Hotkey::CommentLines)
        );
        assert_eq!(
            map.lookup(Surface::Console, "F8", 0),
            Some(Hotkey::ClearConsole)
        );
    }
    #[test]
    fn import_replaces_defaults_and_checks_the_final_map() {
        use Hotkey::*;
        use Surface::*;
        let overrides = [
            ("executeCode".into(), "Ctrl+R|F8".into()),
            ("executeCodeWithoutMovingCursor".into(), "Ctrl+Enter".into()),
            ("consoleClear".into(), "Ctrl+R".into()),
            ("activateFiles".into(), String::new()),
            ("unavailable".into(), "Ctrl+R".into()),
        ];
        let (map, ids) = Keymap::resolve(&overrides, false).unwrap();
        assert_eq!(ids.len(), 4);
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
        use Hotkey::*;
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
        assert_eq!(shortcut(Other, "8", CTRL, mac), Some(Pane("environment")));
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
        assert_eq!(shortcut(Terminal, "2", CTRL, win), Some(Pane("console")));
        assert_eq!(shortcut(Terminal, "l", CTRL, win), None);
        assert_eq!(shortcut(Terminal, "c", CTRL | SHIFT, win), None);
    }
}
