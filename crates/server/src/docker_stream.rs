use anyhow::bail;
use bollard::container::LogOutput;
use bytes::Bytes;
use futures_util::{Stream, StreamExt, stream};
use indexmap::IndexMap;

use crate::agents::LogLines;

const MAX_OUTPUTS_PER_BATCH: usize = 1024;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum StreamType {
    Stdin,
    Stdout,
    Stderr,
}

pub fn output_text(outputs: Vec<LogOutput>) -> String {
    let bytes: Vec<u8> = outputs.into_iter().flat_map(LogOutput::into_bytes).collect();
    String::from_utf8_lossy(&bytes).into_owned()
}

#[derive(Default)]
struct LineDemuxer {
    partial_lines: IndexMap<StreamType, Vec<u8>>,
}

impl LineDemuxer {
    fn push(&mut self, output: LogOutput) -> anyhow::Result<Vec<String>> {
        match output {
            LogOutput::StdIn { message } => Ok(self.append(StreamType::Stdin, message)),
            LogOutput::StdOut { message } => Ok(self.append(StreamType::Stdout, message)),
            LogOutput::StdErr { message } => Ok(self.append(StreamType::Stderr, message)),
            LogOutput::Console { .. } if self.partial_lines.is_empty() => {
                bail!("Container log stream is not multiplexed")
            }
            LogOutput::Console { .. } => Ok(Vec::new()),
        }
    }

    fn append(&mut self, stream_type: StreamType, content: Bytes) -> Vec<String> {
        let partial = self.partial_lines.entry(stream_type).or_default();
        partial.extend_from_slice(&content);
        let Some(last_newline) = partial.iter().rposition(|byte| *byte == b'\n') else { return Vec::new() };
        let rest = partial.split_off(last_newline + 1);
        visible_lines(&std::mem::replace(partial, rest))
    }

    fn finish(self) -> Vec<String> {
        self.partial_lines.values().flat_map(|partial| visible_lines(partial)).collect()
    }
}

fn visible_lines(bytes: &[u8]) -> Vec<String> {
    let lines = String::from_utf8_lossy(bytes);
    lines.split('\n').filter(|line| !line.trim().is_empty()).map(str::to_string).collect()
}

pub fn demux_log_lines(
    raw: impl Stream<Item = Result<LogOutput, bollard::errors::Error>> + Send + 'static,
) -> LogLines {
    let reading = Some((LineDemuxer::default(), Box::pin(raw.ready_chunks(MAX_OUTPUTS_PER_BATCH))));
    stream::try_unfold(reading, |reading| async move {
        let Some((mut demuxer, mut raw)) = reading else { return Ok(None) };
        while let Some(outputs) = raw.next().await {
            let mut lines = Vec::new();
            for output in outputs {
                lines.extend(demuxer.push(output?)?);
            }
            if !lines.is_empty() {
                return Ok(Some((lines, Some((demuxer, raw)))));
            }
        }
        let lines = demuxer.finish();
        Ok((!lines.is_empty()).then_some((lines, None)))
    })
    .boxed()
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use bollard::query_parameters::LogsOptionsBuilder;
    use futures_util::TryStreamExt;

    use super::*;
    use crate::testing::fake_docker::{FakeDockerDaemon, frame};
    use crate::testing::until;

    fn open(daemon: &FakeDockerDaemon, chunks: Vec<Vec<u8>>) -> LogLines {
        daemon.world.lock().log_chunks = chunks;
        demux_log_lines(daemon.docker.logs("container", Some(LogsOptionsBuilder::default().follow(true).build())))
    }

    async fn lines_from(daemon: &FakeDockerDaemon, chunks: Vec<Vec<u8>>) -> anyhow::Result<Vec<String>> {
        Ok(open(daemon, chunks).try_collect::<Vec<_>>().await?.concat())
    }

    #[tokio::test]
    async fn rejoins_lines_frames_and_characters_split_at_every_possible_byte() {
        let daemon = FakeDockerDaemon::start(HashMap::new());
        let bytes = [frame(1, "first é✻\nsec"), frame(1, "ond\n\n"), frame(1, "unterminated")].concat();
        for split in 0..=bytes.len() {
            let (start, end) = bytes.split_at(split);
            let lines = lines_from(&daemon, vec![start.to_vec(), end.to_vec()]).await.unwrap();
            assert_eq!(lines, ["first é✻", "second", "unterminated"], "split at byte {split}");
        }
    }

    #[tokio::test]
    async fn rejoins_a_character_split_across_two_frames() {
        let daemon = FakeDockerDaemon::start(HashMap::new());
        let character = "✻".as_bytes();
        let chunks = vec![frame(1, &character[..1]), frame(2, "other\n"), frame(1, &character[1..]), frame(1, "\n")];
        assert_eq!(lines_from(&daemon, chunks).await.unwrap(), ["other", "✻"]);
    }

    #[tokio::test]
    async fn does_not_splice_stderr_into_a_partial_stdout_line() {
        let daemon = FakeDockerDaemon::start(HashMap::new());
        let chunks = vec![frame(1, "out "), frame(2, "err\n"), frame(1, "put\n")];
        assert_eq!(lines_from(&daemon, chunks).await.unwrap(), ["err", "out put"]);
    }

    #[tokio::test]
    async fn destroys_the_docker_stream_when_the_reader_goes_away() {
        let daemon = FakeDockerDaemon::start(HashMap::new());
        daemon.world.lock().logs_stay_open = true;
        let mut lines = open(&daemon, vec![frame(1, "one\n")]);
        assert_eq!(lines.next().await.unwrap().unwrap(), ["one"]);
        assert_eq!(daemon.world.lock().log_readers_gone, 0);
        drop(lines);
        until("Docker to see the reader leave", || daemon.world.lock().log_readers_gone == 1).await;
    }

    #[tokio::test]
    async fn fails_on_a_stream_that_is_not_multiplexed() {
        let daemon = FakeDockerDaemon::start(HashMap::new());
        let error = lines_from(&daemon, vec![b"plain text output".to_vec()]).await.unwrap_err();
        assert!(error.to_string().contains("invalid multiplexed frame header"), "{error}");

        let raw = LogOutput::Console { message: "plain text output".into() };
        let error = demux_log_lines(stream::iter([Ok(raw)])).try_collect::<Vec<_>>().await.unwrap_err();
        assert!(error.to_string().contains("not multiplexed"), "{error}");
    }

    #[tokio::test]
    async fn ends_quietly_when_the_stream_stops_inside_a_frame() {
        let daemon = FakeDockerDaemon::start(HashMap::new());
        let cut = frame(1, "never finished")[..12].to_vec();
        assert_eq!(lines_from(&daemon, vec![frame(1, "whole\n"), cut]).await.unwrap(), ["whole"]);
    }

    #[test]
    fn concatenates_stdout_and_stderr_frames() {
        let outputs = vec![LogOutput::StdOut { message: "a\n".into() }, LogOutput::StdErr { message: "b\n".into() }];
        assert_eq!(output_text(outputs), "a\nb\n");
    }
}
