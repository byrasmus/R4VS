// Source execution and chunk queue coordination.
use super::*;

pub(super) enum RunTarget {
    Console,
    Statement { advance: bool },
    // The chunk whose button was pressed, or the one holding the caret.
    Chunk(Option<u32>),
}

pub(super) struct Queue {
    session: String,
    // Where each chunk starts and ends. Edits move them.
    pub(super) left: std::collections::VecDeque<Range<usize>>,
    // The command to wait for, once the host has named it, and whether it completed.
    pub(super) command: Option<u32>,
    pub(super) done: bool,
}

impl Ui {
    pub(super) fn execute(&mut self, target: RunTarget) {
        let source = !matches!(target, RunTarget::Console);
        let advance = matches!(target, RunTarget::Statement { advance: true });
        if self.submitted.is_some() || !self.ready && (source || self.continuation.is_none()) {
            return;
        }
        if source && !el("conflict").hidden() {
            set_source_status("Resolve the Source conflict first.");
            return;
        }
        let editor = area(if source { "script" } else { "input" });
        if source {
            if self.source.text.is_empty() {
                return;
            }
            let start = editor.selection_start().unwrap().unwrap();
            let end = editor.selection_end().unwrap().unwrap();
            let (start, end) = if let RunTarget::Chunk(chosen) = target {
                if self.pending {
                    set_source_status("Waiting for edits. Run the chunk again when synchronized.");
                    return;
                }
                let Some(body) = self
                    .source
                    .current_chunk(chosen.unwrap_or(start), chosen.unwrap_or(end))
                else {
                    set_source_status("Place the cursor inside a complete R chunk");
                    return;
                };
                (
                    self.source.offset(body.start) as u32,
                    self.source.offset(body.end) as u32,
                )
            } else {
                (start, end)
            };
            let Some(range) = self
                .source
                .code(self.source.byte(start), self.source.byte(end))
            else {
                set_source_status("Place the cursor inside one R chunk");
                return;
            };
            set_source_status("");
            let offset = self.source.offset(range.start) as u32;
            let (code, next) = execution(
                &self.source.text[range.clone()],
                start - offset,
                end - offset,
                advance,
            );
            let code = range.start + code.start..range.start + code.end;
            if self.source.text[code.clone()].trim().is_empty() {
                return;
            }
            self.submit(Submission::Source(code));
            if let Some(n) = next {
                editor.set_selection_range(n + offset, n + offset).unwrap();
            }
        } else {
            let value = editor.value();
            if !value.trim().is_empty() || self.continuation.is_some() {
                self.submit(Submission::Console(value));
            }
        }
    }

    /// Runs a chunk, or lets it wait for R. A waiting chunk leaves the queue again.
    pub(super) fn run_chunk(&mut self, body: usize) {
        let chunk = self.source.whole(body);
        if let Some(queue) = &mut self.queue
            && let Some(i) = queue
                .left
                .iter()
                .position(|at| Some(at.start) == chunk.as_ref().map(|c| c.start))
        {
            queue.left.remove(i);
            return self.show_queue();
        }
        self.run_chunks([body]);
    }

    // Runs chunks one at a time so each keeps its own Console entry and source line. Chunks
    // chosen while R works come after those that wait already, like in RStudio.
    pub(super) fn run_chunks(&mut self, bodies: impl IntoIterator<Item = usize>) -> bool {
        if !self.queues {
            set_source_status("R cannot take chunks now");
            return false;
        }
        if !el("conflict").hidden() {
            set_source_status("Resolve the Source conflict first.");
            return false;
        }
        let bodies: Vec<_> = bodies.into_iter().collect();
        if bodies.is_empty() {
            set_source_status("No R chunks to run here");
            return false;
        }
        if self.queue.is_none() {
            self.skipped = 0;
        }
        let running = self.running_command;
        let queue = self.queue.get_or_insert_with(|| Queue {
            session: self.session.clone(),
            left: Default::default(),
            command: running,
            done: running.is_none() && self.submitted.is_none(),
        });
        for chunk in bodies
            .into_iter()
            .filter_map(|body| self.source.whole(body))
        {
            if queue.left.iter().all(|at| at.start != chunk.start) {
                queue.left.push_back(chunk);
            }
        }
        self.next_chunk();
        self.show_queue();
        true
    }

    // An error, Stop or another session ends the run. Nothing is replayed. A chunk runs as it
    // reads when its turn comes, and only once VS Code has the same text.
    pub(super) fn next_chunk(&mut self) {
        if self.pending || self.dirty.is_some() || self.submitted.is_some() || !self.ready {
            return;
        }
        let Some(mut queue) = self.queue.take_if(|queue| queue.done) else {
            return;
        };
        if queue.session != self.session {
            return self.show_queue();
        }
        while let Some(chunk) = queue.left.pop_front() {
            let Some(body) = self.source.fenced(chunk.start) else {
                self.skipped += 1;
                continue;
            };
            self.execute(RunTarget::Chunk(Some(body as u32)));
            if self.submitted.is_some() {
                queue.command = None;
                queue.done = false;
                self.queue = Some(queue);
                break;
            }
        }
        if self.queue.is_none() && self.skipped > 0 {
            set_source_status(&self.skipped_text());
        }
        self.show_queue();
    }

    /// Marks the waiting chunks and tells the host their lines, so Copilot can see them.
    fn show_queue(&mut self) {
        if self
            .queue
            .as_ref()
            .is_some_and(|q| q.left.is_empty() && q.done)
        {
            self.queue = None;
        }
        self.tell_queue();
        self.draw_source();
    }

    pub(super) fn tell_queue(&mut self) {
        let lines: Vec<_> = self
            .queued()
            .map(|at| self.source.row(self.source.byte(at as u32)) + 1)
            .collect();
        if lines != self.queued_lines {
            send(Action::Queued { lines: &lines });
            self.queued_lines = lines;
        }
    }

    pub(super) fn drop_queue(&mut self) {
        if let Some(queue) = self.queue.take() {
            self.skipped += queue.left.len();
            if self.ready && self.skipped > 0 {
                set_source_status(&self.skipped_text());
            }
            self.show_queue();
        }
    }

    pub(super) fn skipped_text(&self) -> String {
        match self.skipped {
            1 => "1 waiting chunk did not run".into(),
            n => format!("{n} waiting chunks did not run"),
        }
    }

    pub(super) fn queued(&self) -> impl Iterator<Item = usize> {
        let chunks = self.queue.iter().flat_map(|queue| &queue.left);
        chunks.map(|chunk| chunk.start)
    }
}
