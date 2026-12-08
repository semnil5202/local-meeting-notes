use crate::{
    recording::{PreviewChunk, PreviewPart, PreviewTranscript},
    store::{Meeting, Models, Segment, Store},
    Result,
};
use serde::Deserialize;
use std::{
    ffi::OsStr,
    fs::File,
    io::{self, BufRead, BufReader, Read},
    ops::Range,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::Duration,
};
use tauri::{AppHandle, Manager};

const ENGINES: [&str; 2] = ["ffmpeg", "whisper-cli"];
const FINAL_TRANSCRIPT_ARGS: &[&str] = &["--max-context", "0"];
const VAD_ENGINE: &str = "whisper-vad-speech-segments";
const VAD_MODEL: &str = "ggml-silero-v6.2.0.bin";
const FINAL_AUDIO_FILTER: &str =
    "volume=9dB,alimiter=limit=0.89:attack=5:release=70:level=0:latency=1";
const VAD_ARGS: &[&str] = &[
    "--vad-threshold",
    "0.3875",
    "--vad-min-speech-duration-ms",
    "160",
    "--vad-min-silence-duration-ms",
    "185",
    "--vad-speech-pad-ms",
    "155",
];
const TRANSCRIPT_RETRY_CONTEXT: f64 = 2.0;
pub(crate) type Progress<'a> = &'a (dyn Fn(u8) + Sync);

#[derive(Clone, Copy)]
pub(crate) struct JobControl<'a> {
    pub cancelled: &'a AtomicBool,
    pub progress: Option<Progress<'a>>,
}

impl JobControl<'_> {
    pub fn check(self) -> io::Result<()> {
        if self.cancelled.load(Ordering::Acquire) {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "작업이 취소되었습니다.",
            ));
        }
        Ok(())
    }
}

pub(crate) fn engine(app: &AppHandle, name: &str) -> Option<PathBuf> {
    let bundled = app
        .path()
        .resource_dir()
        .ok()
        .map(|dir| dir.join("runtime").join(name));
    let executable = app.path().executable_dir().ok().map(|dir| dir.join(name));
    let mut paths = bundled.into_iter().chain(executable);
    paths.find(|path| path.is_file()).or_else(|| {
        if !cfg!(debug_assertions) {
            return None;
        }
        let configured =
            std::env::var_os("MEETING_ENGINE_DIR").map(|dir| PathBuf::from(dir).join(name));
        let path = std::env::var_os("PATH");
        configured
            .into_iter()
            .chain(
                path.as_ref()
                    .into_iter()
                    .flat_map(std::env::split_paths)
                    .map(|dir| dir.join(name)),
            )
            .find(|path| path.is_file())
    })
}

pub fn missing_engines(app: &AppHandle) -> Vec<String> {
    ENGINES
        .into_iter()
        .filter(|name| engine(app, name).is_none())
        .map(str::to_owned)
        .collect()
}

pub fn run(
    app: &AppHandle,
    store: &Store,
    meeting: &Meeting,
    models: &Models,
    auto_separate: bool,
    preview: PreviewTranscript,
    control: JobControl<'_>,
) -> Result<Option<Meeting>> {
    process(
        |name| engine(app, name),
        store,
        meeting,
        models,
        auto_separate,
        preview,
        control,
    )
}

fn process(
    engine_path: impl Fn(&str) -> Option<PathBuf>,
    store: &Store,
    meeting: &Meeting,
    models: &Models,
    auto_separate: bool,
    preview: PreviewTranscript,
    control: JobControl<'_>,
) -> Result<Option<Meeting>> {
    if !store.begin_transcription(&meeting.id)? {
        return Ok(None);
    }
    control.check()?;
    if !meeting.segments.is_empty() {
        return store.save_transcript(
            &meeting.id,
            &meeting.segments,
            meeting.duration,
            auto_separate,
        );
    }

    let work = tempfile::tempdir()?;
    let wav = work.path().join("audio.wav");
    let ffmpeg = engine_path("ffmpeg");
    normalize_audio(ffmpeg.clone(), &meeting.original, &wav, control)?;

    let executable = engine_path("whisper-cli");
    let vad_model = engine_path(VAD_MODEL);
    let mut audio = hound::WavReader::open(&wav)?;
    let rate = f64::from(audio.spec().sample_rate);
    let duration = f64::from(audio.duration()) / rate;
    // The final VAD pass needs the full recording to preserve its speech boundaries.
    let reused = if vad_model.is_none() && preview.model.as_ref() == Some(&models.whisper) {
        merge_preview(preview.parts, duration, |start, end| {
            control.check()?;
            let first = (start * rate).round() as u32;
            let last = (end * rate).round() as u32;
            if first == last {
                return Ok(Vec::new());
            }
            let output = work.path().join(format!("gap-{first}"));
            let gap = output.with_extension("wav");
            write_audio_range(&mut audio, &gap, first, last)?;
            transcribe_wav(
                executable.clone(),
                models,
                &gap,
                &output,
                None,
                JobControl {
                    progress: Some(&|percent| {
                        if let Some(progress) = control.progress {
                            let covered = start + (end - start) * f64::from(percent) / 100.0;
                            progress((100.0 * covered / duration) as u8);
                        }
                    }),
                    ..control
                },
            )
        })
        .unwrap_or_else(|error| {
            eprintln!("Could not reuse recording preview: {error}");
            None
        })
    } else {
        None
    };
    control.check()?;
    let transcription_wav = if vad_model.is_some() {
        let boosted = work.path().join("transcription-audio.wav");
        convert_audio(
            ffmpeg,
            wav.as_os_str(),
            &boosted,
            Some(FINAL_AUDIO_FILTER),
            control,
        )?;
        let prepared = hound::WavReader::open(&boosted)?;
        if prepared.spec() != audio.spec() || prepared.duration() != audio.duration() {
            return Err("전사용 음량 보정 후 오디오의 시간 정보가 달라졌습니다.".into());
        }
        boosted
    } else {
        wav
    };
    let segments = match reused {
        Some(segments) => segments,
        None => transcribe_wav(
            executable.clone(),
            models,
            &transcription_wav,
            &work.path().join("transcript"),
            vad_model.as_deref(),
            control,
        )?,
    };
    let mut segments = retry_suspicious_transcript(segments, duration, |start, end| {
        control.check()?;
        let first = (start * rate).round() as u32;
        let last = (end * rate).round() as u32;
        let output = work.path().join(format!("repeat-{first}-{last}"));
        let clip = output.with_extension("wav");
        write_audio_range(&mut audio, &clip, first, last)?;
        transcribe_wav(
            executable.clone(),
            models,
            &clip,
            &output,
            None,
            JobControl {
                progress: None,
                ..control
            },
        )
    });
    let dictionary = store.transcript_dictionary()?;
    let corrector = crate::transcript_dictionary::Corrector::new(&dictionary);
    for segment in &mut segments {
        control.check()?;
        if let Some(corrected) = corrector.correct(&segment.text) {
            segment.text = corrected;
        }
    }
    control.check()?;
    store.save_transcript(&meeting.id, &segments, duration, auto_separate)
}

fn write_audio_range(
    audio: &mut hound::WavReader<BufReader<File>>,
    path: &Path,
    first: u32,
    last: u32,
) -> Result<()> {
    audio.seek(first)?;
    let mut writer = hound::WavWriter::create(path, audio.spec())?;
    for sample in audio.samples::<i16>().take((last - first) as usize) {
        writer.write_sample(sample?)?;
    }
    writer.finalize()?;
    Ok(())
}

fn retry_separator(character: char) -> bool {
    character.is_whitespace() || "~～,.，。…!?！？-–—·".contains(character)
}

fn repeated_syllables(text: &str) -> Vec<Range<usize>> {
    let mut runs = Vec::new();
    let mut characters = text
        .char_indices()
        .filter(|&(_, c)| !retry_separator(c))
        .peekable();
    while let Some((start, syllable)) = characters.next() {
        let mut count = 1;
        let mut end = start + syllable.len_utf8();
        while let Some((index, next)) = characters.next_if(|&(_, next)| next == syllable) {
            end = index + next.len_utf8();
            count += 1;
        }
        if count >= 4 && matches!(syllable, '가'..='힣') && !matches!(syllable, '네' | '예' | '응')
        {
            runs.push(start..end);
        }
    }
    runs
}

fn repeated_murmur(text: &str) -> bool {
    let compact: String = text.chars().filter(|&c| !retry_separator(c)).collect();
    compact.len() >= "으음".len() * 3 && compact.trim_start_matches("으음").is_empty()
}

fn numeric_list(text: &str) -> bool {
    let text = text.trim().trim_end_matches(['.', '。', '!', '?', '…']);
    let mut count = 0;
    for item in text.split([',', '，']).map(str::trim) {
        if item.is_empty() || !item.bytes().all(|byte| byte.is_ascii_digit()) {
            return false;
        }
        count += 1;
    }
    count >= 5
}

fn short_fragments(text: &str) -> Option<Vec<&str>> {
    let mut parts = text.trim().split(['-', '–', '—']);
    if parts.next() != Some("") {
        return None;
    }
    parts
        .map(|part| {
            let part = part.trim();
            let word = part.trim_end_matches(['?', '!', '？', '！']).trim_end();
            (word.len() < part.len()
                && (1..=2).contains(&word.chars().count())
                && word.chars().all(|c| matches!(c, '가'..='힣')))
            .then_some(word)
        })
        .collect()
}

fn repeated_fragment_group(segments: &[Segment]) -> usize {
    let Some(first) = segments.first() else {
        return 0;
    };
    let mut previous_end = first.start;
    let mut seen = Vec::new();
    let mut count = 0;
    for (index, segment) in segments.iter().enumerate() {
        if segment.end - first.start > 4.0 || segment.start - previous_end > 1.0 {
            break;
        }
        let Some(fragments) = short_fragments(&segment.text) else {
            break;
        };
        let mut repeated = false;
        for word in fragments {
            repeated |= seen.contains(&word);
            seen.push(word);
        }
        if repeated {
            count = index + 1;
        }
        previous_end = segment.end;
    }
    count
}

fn retry_group_len(segments: &[Segment]) -> usize {
    let text = &segments[0].text;
    if numeric_list(text) || repeated_murmur(text) || !repeated_syllables(text).is_empty() {
        1
    } else {
        repeated_fragment_group(segments)
    }
}

fn transcript_words(text: &str) -> String {
    text.chars().filter(|c| c.is_alphanumeric()).collect()
}

fn has_distinct_korean_syllables(text: &str) -> bool {
    let mut syllables = text.chars().filter(|c| matches!(c, '가'..='힣'));
    syllables
        .next()
        .is_some_and(|first| syllables.any(|syllable| syllable != first))
}

fn keeps_surrounding_words(original: &str, replacement: &str) -> bool {
    let runs = repeated_syllables(original);
    let (Some(first), Some(last)) = (runs.first(), runs.last()) else {
        return true;
    };
    let prefix = transcript_words(&original[..first.start]);
    let suffix = transcript_words(&original[last.end..]);
    let normalized = transcript_words(replacement);
    let Some(mut remaining) = normalized
        .strip_prefix(&prefix)
        .and_then(|middle| middle.strip_suffix(&suffix))
    else {
        return false;
    };
    if remaining.is_empty() {
        return false;
    }
    for pair in runs.windows(2) {
        let words = transcript_words(&original[pair[0].end..pair[1].start]);
        let Some((_, rest)) = remaining.split_once(&words) else {
            return false;
        };
        remaining = rest;
    }
    true
}

fn retry_suspicious_transcript(
    segments: Vec<Segment>,
    duration: f64,
    mut transcribe: impl FnMut(f64, f64) -> Result<Vec<Segment>>,
) -> Vec<Segment> {
    let mut result = Vec::with_capacity(segments.len());
    let mut remaining = segments.as_slice();
    while let Some(first) = remaining.first() {
        let group_len = retry_group_len(remaining);
        let (group, rest) = remaining.split_at(group_len.max(1));
        remaining = rest;
        if group_len == 0 {
            result.push(first.clone());
            continue;
        }
        let candidate_start = first.start;
        let candidate_end = group[group.len() - 1].end;
        let start = (candidate_start - TRANSCRIPT_RETRY_CONTEXT).max(0.0);
        let end = (candidate_end + TRANSCRIPT_RETRY_CONTEXT).min(duration);
        match transcribe(start, end) {
            Ok(mut replacement) => {
                // Context is read for recognition, but only complete segments in the candidate can be saved.
                for segment in &mut replacement {
                    segment.start += start;
                    segment.end += start;
                }
                replacement.retain(|part| {
                    let midpoint = (part.start + part.end) / 2.0;
                    midpoint >= candidate_start && midpoint < candidate_end
                });
                let text = replacement
                    .iter()
                    .map(|part| part.text.as_str())
                    .collect::<Vec<_>>()
                    .join(" ");
                if has_distinct_korean_syllables(&text)
                    && repeated_syllables(&text).is_empty()
                    && !repeated_murmur(&text)
                    && replacement.iter().all(|part| {
                        part.start >= candidate_start - 1e-6 && part.end <= candidate_end + 1e-6
                    })
                    && (0..replacement.len())
                        .all(|index| retry_group_len(&replacement[index..]) == 0)
                    && (group_len > 1 || keeps_surrounding_words(&first.text, &text))
                {
                    result.extend(replacement);
                    continue;
                }
            }
            Err(error) => eprintln!("Could not re-transcribe suspected transcript output: {error}"),
        }
        result.extend_from_slice(group);
    }
    for (index, segment) in result.iter_mut().enumerate() {
        segment.id = index + 1;
    }
    result
}

fn merge_preview(
    parts: Vec<PreviewPart>,
    duration: f64,
    mut transcribe_gap: impl FnMut(f64, f64) -> Result<Vec<Segment>>,
) -> Result<Option<Vec<Segment>>> {
    const BOUNDARY_SECONDS: f64 = 1.0;
    let mut segments = Vec::new();
    let mut gaps = Vec::new();
    let mut covered = 0.0;
    for part in parts.into_iter().filter(|part| !part.segments.is_empty()) {
        let end = part.end.min(duration);
        if !part.start.is_finite()
            || !part.end.is_finite()
            || part.start < covered
            || end <= part.start
        {
            return Ok(None);
        }
        if part.start > covered {
            gaps.push((covered, part.start));
        }
        covered = end;
        segments.extend(part.segments.into_iter().filter_map(|mut segment| {
            segment.end = segment.end.min(end);
            (segment.start >= part.start && segment.start < segment.end).then_some(segment)
        }));
    }
    if segments.is_empty() {
        return Ok(None);
    }
    if covered < duration {
        gaps.push((covered, duration));
    }

    // Re-decode context on each side and replace whole cached segments at the seam.
    let mut replacements: Vec<(f64, f64)> = Vec::new();
    for (start, end) in gaps {
        let mut start = (start - BOUNDARY_SECONDS).max(0.0);
        let mut end = (end + BOUNDARY_SECONDS).min(duration);
        for segment in segments.iter().rev() {
            if segment.start < start && start < segment.end {
                start = segment.start;
            }
        }
        for segment in &segments {
            if segment.start < end && end < segment.end {
                end = segment.end;
            }
        }
        match replacements.last_mut() {
            Some((_, last_end)) if start <= *last_end => *last_end = last_end.max(end),
            _ => replacements.push((start, end)),
        }
    }
    if replacements.as_slice() == [(0.0, duration)] {
        return Ok(None);
    }

    let mut recovered = Vec::new();
    for &(start, end) in &replacements {
        let replacement = transcribe_gap(start, end)?;
        if replacement.is_empty()
            && segments
                .iter()
                .any(|segment| segment.start < end && start < segment.end)
        {
            return Ok(None);
        }
        recovered.extend(replacement.into_iter().filter_map(|mut segment| {
            segment.start += start;
            segment.end = (segment.end + start).min(end);
            (segment.start < segment.end).then_some(segment)
        }));
    }
    segments.retain(|segment| {
        !replacements
            .iter()
            .any(|&(start, end)| segment.start < end && start < segment.end)
    });
    segments.extend(recovered);
    segments.sort_by(|a, b| a.start.total_cmp(&b.start).then(a.end.total_cmp(&b.end)));
    for (index, segment) in segments.iter_mut().enumerate() {
        segment.id = index + 1;
    }
    Ok((!segments.is_empty()).then_some(segments))
}

pub fn transcribe_preview(
    engine_path: impl Fn(&str) -> Option<PathBuf>,
    models: &Models,
    chunk: PreviewChunk,
    control: JobControl<'_>,
) -> Result<PreviewPart> {
    control.check()?;
    let rate = f64::from(chunk.sample_rate);
    let start = chunk.first_sample as f64 / rate;
    let end = (chunk.first_sample + chunk.samples.len() as u64) as f64 / rate;
    let work = tempfile::tempdir()?;
    let input = work.path().join("input.wav");
    let mut writer = hound::WavWriter::create(
        &input,
        hound::WavSpec {
            channels: 1,
            sample_rate: chunk.sample_rate,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        },
    )?;
    let mut pcm = writer.get_i16_writer(chunk.samples.len() as u32);
    for sample in chunk.samples {
        pcm.write_sample(sample);
    }
    pcm.flush()?;
    writer.finalize()?;
    let wav = if chunk.sample_rate == 16000 {
        input
    } else {
        let wav = work.path().join("audio.wav");
        normalize_audio(
            engine_path("ffmpeg"),
            input.to_str().ok_or("오디오 경로를 읽을 수 없습니다.")?,
            &wav,
            control,
        )?;
        wav
    };
    let mut segments = transcribe_wav(
        engine_path("whisper-cli"),
        models,
        &wav,
        &work.path().join("transcript"),
        None,
        control,
    )?;
    if segments
        .iter()
        .any(|segment| suspicious_preview(&segment.text))
    {
        if let (Some(executable), Some(model)) = (engine_path(VAD_ENGINE), engine_path(VAD_MODEL)) {
            match preview_speech(executable, &model, &wav, control) {
                Ok(speech) => filter_preview(&mut segments, &speech),
                Err(error) => eprintln!("Could not check preview speech: {error}"),
            }
        }
    }
    control.check()?;
    for segment in &mut segments {
        segment.start += start;
        segment.end = (segment.end + start).min(end);
    }
    Ok(PreviewPart {
        start,
        end,
        segments,
    })
}

fn suspicious_preview(text: &str) -> bool {
    let compact: String = text.chars().filter(|c| c.is_alphanumeric()).collect();
    compact == "감사합니다"
        || compact.contains("다음영상에서만나요")
        || compact.contains("시청해주셔서감사합니다")
        || compact.starts_with("한글자막")
        || repeated_murmur(text)
        || !repeated_syllables(text).is_empty()
        || ["네", "예", "응"]
            .into_iter()
            .any(|ack| compact.len() >= 4 * ack.len() && compact.trim_start_matches(ack).is_empty())
}

fn filter_preview(segments: &mut Vec<Segment>, speech: &[Range<f64>]) {
    const TIMESTAMP_TOLERANCE: f64 = 0.2;
    segments.retain(|segment| {
        !suspicious_preview(&segment.text)
            || speech.iter().any(|range| {
                range.start < segment.end + TIMESTAMP_TOLERANCE
                    && segment.start - TIMESTAMP_TOLERANCE < range.end
            })
    });
}

fn preview_speech(
    executable: PathBuf,
    model: &Path,
    wav: &Path,
    control: JobControl<'_>,
) -> Result<Vec<Range<f64>>> {
    let mut vad = command(Some(executable), VAD_ENGINE)?;
    vad.arg("-f")
        .arg(wav)
        .arg("--vad-model")
        .arg(model)
        .arg("--no-prints")
        .args(VAD_ARGS);
    let output = run_inference(&mut vad, "임시 전사 발화 확인", &[], control)?;
    parse_preview_speech(std::str::from_utf8(&output)?)
}

fn parse_preview_speech(output: &str) -> Result<Vec<Range<f64>>> {
    let mut lines = output
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty());
    let count = lines
        .next()
        .and_then(|line| line.strip_prefix("Detected "))
        .and_then(|line| line.strip_suffix(" speech segments:"))
        .ok_or("발화 확인 결과 헤더를 읽을 수 없습니다.")?
        .parse::<usize>()?;
    let mut speech = Vec::new();
    for line in lines {
        let (_, range) = line
            .split_once(": start = ")
            .ok_or("발화 확인 결과를 읽을 수 없습니다.")?;
        let (start, end) = range
            .split_once(", end = ")
            .ok_or("발화 확인 시간 구간을 읽을 수 없습니다.")?;
        let start = start.parse::<f64>()? / 100.0;
        let end = end.parse::<f64>()? / 100.0;
        if !start.is_finite() || !end.is_finite() || start < 0.0 || end <= start {
            return Err("발화 확인 시간 구간이 잘못되었습니다.".into());
        }
        speech.push(start..end);
    }
    if speech.len() != count {
        return Err("발화 확인 구간 수가 결과와 일치하지 않습니다.".into());
    }
    Ok(speech)
}

fn transcribe_wav(
    executable: Option<PathBuf>,
    models: &Models,
    wav: &Path,
    output: &Path,
    vad_model: Option<&Path>,
    control: JobControl<'_>,
) -> Result<Vec<Segment>> {
    let audio = hound::WavReader::open(wav)?;
    let duration = f64::from(audio.duration()) / f64::from(audio.spec().sample_rate);
    drop(audio);

    let mut whisper = command(executable, "whisper-cli")?;
    whisper
        .arg("-m")
        .arg(&models.whisper)
        .arg("-f")
        .arg(wav)
        .args(["-l", "ko", "-oj", "-of"])
        .arg(output)
        .args(FINAL_TRANSCRIPT_ARGS);
    if let Some(vad_model) = vad_model {
        whisper
            .args(["--vad", "--vad-model"])
            .arg(vad_model)
            .args(VAD_ARGS);
    }
    if control.progress.is_some() {
        whisper.arg("--print-progress");
    }
    run_inference(&mut whisper, "한국어 전사", &["--no-gpu"], control)?;
    read_transcript(&output.with_extension("json"), duration)
}

pub(crate) fn normalize_audio(
    path: Option<PathBuf>,
    original: &str,
    wav: &Path,
    control: JobControl<'_>,
) -> Result<()> {
    convert_audio(path, original.as_ref(), wav, None, control)
}

fn convert_audio(
    path: Option<PathBuf>,
    original: &OsStr,
    wav: &Path,
    filter: Option<&str>,
    control: JobControl<'_>,
) -> Result<()> {
    let mut ffmpeg = command(path, "ffmpeg")?;
    ffmpeg
        .args([
            "-nostdin",
            "-hide_banner",
            "-loglevel",
            "error",
            "-protocol_whitelist",
            "file,pipe",
            "-i",
        ])
        .arg(original)
        .args(["-map", "0:a:0"]);
    if let Some(filter) = filter {
        ffmpeg.args(["-af", filter]);
    }
    ffmpeg
        .args(["-vn", "-ac", "1", "-ar", "16000", "-c:a", "pcm_s16le"])
        .arg(wav);
    run_inference(
        &mut ffmpeg,
        if filter.is_some() {
            "전사용 음량 보정"
        } else {
            "오디오 변환"
        },
        &[],
        JobControl {
            progress: None,
            ..control
        },
    )?;
    Ok(())
}

pub(crate) fn command(path: Option<PathBuf>, name: &str) -> Result<Command> {
    let path = path.ok_or_else(|| format!("{name} 실행 파일을 찾을 수 없습니다."))?;
    let mut command = Command::new(path);
    command.stdin(Stdio::null());
    Ok(command)
}

pub(crate) fn run_inference(
    command: &mut Command,
    stage: &str,
    cpu_args: &[&str],
    control: JobControl<'_>,
) -> Result<Vec<u8>> {
    let launch = |command: &mut Command| -> Result<Output> {
        control.check()?;
        if let Some(progress) = control.progress {
            progress(0);
        }
        let result = streaming_output(command, control);
        control.check()?;
        Ok(result.map_err(|error| format!("{stage} 실행 오류 ({error})"))?)
    };
    let mut result = launch(command)?;
    if !result.status.success() && !cpu_args.is_empty() {
        let logs = String::from_utf8_lossy(&result.stderr);
        if logs.lines().any(|line| {
            let line = line.to_ascii_lowercase();
            (line.contains("metal") || line.contains("mtl"))
                && (line.contains("failed")
                    || line.contains("error")
                    || line.contains("out of memory"))
        }) {
            result = launch(command.args(cpu_args))?;
        }
    }
    if !result.status.success() {
        let details = String::from_utf8_lossy(&result.stderr);
        let last_line = details
            .lines()
            .rev()
            .find(|line| !line.trim().is_empty())
            .unwrap_or_default();
        let detail: String = last_line.chars().take(240).collect();
        return Err(format!("{stage} 실패 ({}). {detail}", result.status).into());
    }
    Ok(result.stdout)
}

fn streaming_output(command: &mut Command, control: JobControl<'_>) -> io::Result<Output> {
    let mut child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let mut stdout = child.stdout.take().expect("piped stdout");
    let stderr = child.stderr.take().expect("piped stderr");
    thread::scope(|scope| {
        let stdout = scope.spawn(move || {
            let mut bytes = Vec::new();
            stdout.read_to_end(&mut bytes)?;
            Ok::<_, io::Error>(bytes)
        });
        let stderr = scope.spawn(move || {
            let mut reader = BufReader::new(stderr);
            let mut logs = Vec::new();
            let mut line = Vec::new();
            while reader.read_until(b'\n', &mut line)? > 0 {
                if let Some((progress, percent)) = control.progress.and_then(|progress| {
                    progress_percent(&String::from_utf8_lossy(&line))
                        .map(|percent| (progress, percent))
                }) {
                    progress(percent);
                } else {
                    logs.extend_from_slice(&line);
                }
                line.clear();
            }
            Ok::<_, std::io::Error>(logs)
        });
        let status = loop {
            if control.check().is_err() {
                let _ = child.kill();
                break child.wait();
            }
            match child.try_wait() {
                Ok(Some(status)) => break Ok(status),
                Ok(None) => thread::sleep(Duration::from_millis(25)),
                Err(error) => {
                    let _ = child.kill();
                    child.wait()?;
                    break Err(error);
                }
            }
        }?;
        Ok(Output {
            status,
            stdout: stdout.join().expect("stdout reader")?,
            stderr: stderr.join().expect("stderr reader")?,
        })
    })
}

fn progress_percent(line: &str) -> Option<u8> {
    let value = line
        .trim()
        .strip_prefix("progress ")
        .or_else(|| {
            line.trim()
                .strip_prefix("whisper_print_progress_callback: progress =")
        })?
        .strip_suffix('%')?
        .trim()
        .parse::<f64>()
        .ok()?;
    (0.0..=100.0).contains(&value).then_some(value as u8)
}

#[derive(Deserialize)]
struct WhisperOutput {
    transcription: Vec<WhisperSegment>,
}

#[derive(Deserialize)]
struct WhisperSegment {
    offsets: WhisperOffsets,
    text: String,
}

#[derive(Deserialize)]
struct WhisperOffsets {
    from: u64,
    to: u64,
}

fn read_transcript(path: &Path, duration: f64) -> Result<Vec<Segment>> {
    let output: WhisperOutput = serde_json::from_reader(BufReader::new(File::open(path)?))?;
    let segments = output
        .transcription
        .into_iter()
        .filter_map(|part| {
            let text = part.text.trim().to_owned();
            let start = (part.offsets.from as f64 / 1000.0).min(duration);
            let end = (part.offsets.to as f64 / 1000.0).min(duration);
            (!text.is_empty() && end > start).then_some((start, end, text))
        })
        .enumerate()
        .map(|(index, (start, end, text))| Segment {
            id: index + 1,
            start,
            end,
            text,
        })
        .collect();
    Ok(segments)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_hides_suspicious_text_only_without_nearby_speech() -> Result<()> {
        let speech = parse_preview_speech(
            "\nDetected 1 speech segments:\nSpeech segment 0: start = 210.00, end = 250.00\n",
        )?;
        let mut segments = vec![
            test_segment(0.0, 0.4, "다음 영상에서 만나요."),
            test_segment(0.5, 0.9, "네, 네, 네, 네."),
            test_segment(1.0, 1.4, "네."),
            test_segment(1.4, 1.8, "일반 발언"),
            test_segment(1.8, 2.0, "감사합니다."),
        ];
        filter_preview(&mut segments, &speech);
        assert_eq!(
            segments.iter().map(|s| s.text.as_str()).collect::<Vec<_>>(),
            ["네.", "일반 발언", "감사합니다."]
        );
        assert!(parse_preview_speech("Detected 0 speech segments:")?.is_empty());
        assert!(parse_preview_speech("Detected 1 speech segments:").is_err());
        Ok(())
    }

    #[test]
    fn detects_syllable_and_number_runs_without_flagging_normal_numbers_or_responses() {
        for text in [
            "음~ 음~ 음~ 음~",
            "어어어어",
            "- 오오오오오...",
            "으음 으음 으음",
            "스 스 스 스",
            "음음음음 다음 주에 확인할게요",
            "이렇게 탁탁탁탁 맞춰서",
            "1,2,3,3,4",
            "1, 2, 3, 4, 5.",
        ] {
            assert_eq!(
                retry_group_len(&[test_segment(0.0, 1.0, text)]),
                1,
                "{text}"
            );
        }
        for text in [
            "음~ 음~",
            "어어어",
            "이히이히이히",
            "네~네~네~네~",
            "확인해볼게요~ 그러면 이거 논의해봅시다~",
            "코드 대조. 코드 대조.",
            "1, 2, 3, 4",
            "1 2 3 4 5",
            "1, 2, 3, 4, 5개",
            "예를 들어 1, 2, 3, 4, 5",
        ] {
            assert_eq!(
                retry_group_len(&[test_segment(0.0, 1.0, text)]),
                0,
                "{text}"
            );
        }
    }

    fn test_segment(start: f64, end: f64, text: &str) -> Segment {
        Segment {
            id: 9,
            start,
            end,
            text: text.into(),
        }
    }

    #[test]
    fn groups_repeated_short_fragments_within_four_seconds() {
        let segment = test_segment;
        for (segments, expected) in [
            (vec![segment(0.0, 3.0, "-뭐나? - 뭐나?")], 1),
            (
                vec![segment(0.0, 2.0, "-지?"), segment(2.0, 4.0, "-지?")],
                2,
            ),
            (
                vec![segment(0.0, 2.0, "-지?"), segment(2.0, 4.1, "-지?")],
                0,
            ),
            (
                vec![segment(0.0, 1.0, "-지?"), segment(2.1, 3.0, "-지?")],
                0,
            ),
            (vec![segment(0.0, 3.0, "-왜? - 뭐?")], 0),
            (
                vec![segment(0.0, 2.0, "-지? -지?"), segment(2.0, 3.0, "-왜?")],
                1,
            ),
        ] {
            assert_eq!(retry_group_len(&segments), expected);
        }
    }

    #[test]
    fn retries_fragment_groups_once_and_keeps_the_original_if_retry_is_empty() {
        let segment = test_segment;
        let mut windows = Vec::new();
        let result = retry_suspicious_transcript(
            vec![segment(0.5, 1.0, "-지?"), segment(1.0, 2.0, "-지?")],
            3.0,
            |start, end| {
                windows.push((start, end));
                Ok(vec![])
            },
        );
        assert_eq!(windows, [(0.0, 3.0)]);
        assert_eq!(
            result
                .iter()
                .map(|part| part.text.as_str())
                .collect::<Vec<_>>(),
            ["-지?", "-지?"]
        );
    }

    #[test]
    fn applies_only_complete_retries_that_preserve_the_words_around_a_repetition() {
        let segment = test_segment;
        let original = "이렇게 좀 드드드드 맞춰서";
        for (retry, expected) in [
            (
                segment(2.0, 3.0, "이렇게 좀 다시 맞춰서"),
                "이렇게 좀 다시 맞춰서",
            ),
            (segment(2.0, 3.0, "이렇게 좀 다시 맞출게요"), original),
            (segment(1.9, 3.0, "이렇게 좀 다시 맞춰서"), original),
            (segment(2.0, 3.0, "이렇게 좀 드드드드 맞춰서"), original),
        ] {
            let result =
                retry_suspicious_transcript(vec![segment(4.0, 6.0, original)], 10.0, |_, _| {
                    Ok(vec![retry.clone()])
                });
            assert_eq!(result[0].text, expected);
        }
    }

    #[test]
    fn keeps_a_numeric_list_when_the_retry_is_another_list_or_has_no_korean_words() {
        let original = "1,2,3,3,4";
        for (retry, expected) in [
            ("1, 2, 3, 4, 5", original),
            ("何? また足.", original),
            ("쓰는 편이긴 한데", "쓰는 편이긴 한데"),
        ] {
            let result = retry_suspicious_transcript(
                vec![test_segment(5.0, 7.0, original)],
                10.0,
                |_, _| Ok(vec![test_segment(2.0, 3.0, retry)]),
            );
            assert_eq!(result[0].text, expected);
        }
    }

    #[test]
    fn ignores_neighboring_context_but_preserves_a_fragment_if_retry_is_only_a_repetition() {
        let segment = test_segment;
        let result =
            retry_suspicious_transcript(vec![segment(4.0, 6.0, "-뭐? -뭐?")], 10.0, |_, _| {
                Ok(vec![segment(2.0, 3.0, "뭐?"), segment(3.0, 4.0, "뭐?")])
            });
        assert_eq!(result[0].text, "-뭐? -뭐?");

        let result =
            retry_suspicious_transcript(vec![segment(4.0, 6.0, "1,2,3,4,5")], 10.0, |_, _| {
                Ok(vec![
                    segment(0.0, 2.5, "앞 문장"),
                    segment(2.5, 3.5, "쓰는 편이긴 한데"),
                    segment(3.5, 6.0, "다음 문장"),
                ])
            });
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].text, "쓰는 편이긴 한데");
    }

    #[test]
    fn keeps_only_the_flagged_interval_from_the_retry() {
        let segment = |start, end, text: &str| Segment {
            id: 9,
            start,
            end,
            text: text.into(),
        };
        let result = retry_suspicious_transcript(
            vec![
                segment(2.0, 3.0, "앞 문장"),
                segment(4.0, 6.0, "음음음음"),
                segment(7.0, 8.0, "네"),
                segment(9.0, 10.0, "오오오오"),
                segment(11.0, 12.0, "어어어어"),
                segment(13.0, 14.0, "음음음음"),
            ],
            15.0,
            |start, end| match (start, end) {
                (2.0, 8.0) => Ok(vec![
                    segment(0.0, 1.0, "앞 문장"),
                    segment(2.0, 3.0, "다시 확인"),
                    segment(5.0, 6.0, "네"),
                ]),
                (7.0, 12.0) => Ok(vec![segment(2.0, 3.0, "오오오오")]),
                (9.0, 14.0) => Ok(Vec::new()),
                (11.0, 15.0) => Err("engine unavailable".into()),
                _ => panic!("unexpected retry range: {start}–{end}"),
            },
        );
        assert_eq!(
            result
                .iter()
                .map(|s| (s.id, s.start, s.end, s.text.as_str()))
                .collect::<Vec<_>>(),
            [
                (1, 2.0, 3.0, "앞 문장"),
                (2, 4.0, 5.0, "다시 확인"),
                (3, 7.0, 8.0, "네"),
                (4, 9.0, 10.0, "오오오오"),
                (5, 11.0, 12.0, "어어어어"),
                (6, 13.0, 14.0, "음음음음"),
            ]
        );
    }

    #[test]
    fn reads_progress_for_both_engines() {
        assert_eq!(
            progress_percent("whisper_print_progress_callback: progress =  25%\n"),
            Some(25)
        );
        assert_eq!(progress_percent("progress 92.84%\n"), Some(92));
        assert_eq!(progress_percent("progress 100.00%"), Some(100));
        assert_eq!(progress_percent("progress 101%"), None);
        assert_eq!(progress_percent("model loaded"), None);
    }

    #[cfg(unix)]
    #[test]
    fn streams_progress_without_consuming_engine_stdout() -> Result<()> {
        let mut child = Command::new("sh");
        child.args(["-c", "printf 'result'; printf 'progress 92.84%%\\n' >&2"]);
        let percent = std::sync::atomic::AtomicU8::new(0);
        let stdout = run_inference(
            &mut child,
            "test",
            &[],
            JobControl {
                cancelled: &AtomicBool::new(false),
                progress: Some(&|value| {
                    percent.store(value, Ordering::Relaxed);
                }),
            },
        )?;
        assert_eq!(stdout, b"result");
        assert_eq!(percent.into_inner(), 92);
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn cancels_a_running_engine_without_retrying_on_cpu() -> Result<()> {
        let cancelled = AtomicBool::new(false);
        let mut child = Command::new("sh");
        child.args([
            "-c",
            "printf 'Metal error\nprogress 25%%\n' >&2; exec sleep 30",
        ]);
        let start = std::time::Instant::now();
        let result = run_inference(
            &mut child,
            "test",
            &["--no-gpu"],
            JobControl {
                cancelled: &cancelled,
                progress: Some(&|percent| {
                    if percent == 25 {
                        cancelled.store(true, Ordering::Release);
                    }
                }),
            },
        );
        let error = result.expect_err("cancelled engine must fail");
        assert_eq!(
            error.downcast_ref::<io::Error>().unwrap().kind(),
            io::ErrorKind::Interrupted
        );
        assert!(start.elapsed() < Duration::from_secs(5));
        assert!(!child.get_args().any(|arg| arg == "--no-gpu"));
        Ok(())
    }

    #[test]
    fn reuses_completed_ranges_and_replaces_segments_at_gap_edges() -> Result<()> {
        let segment = |start, end, text: &str| Segment {
            id: 0,
            start,
            end,
            text: text.into(),
        };
        let parts = vec![
            PreviewPart {
                start: 0.0,
                end: 10.0,
                segments: vec![segment(2.0, 4.0, "앞부분"), segment(8.0, 10.0, "잘린 발언")],
            },
            PreviewPart {
                start: 10.0,
                end: 15.0,
                segments: Vec::new(),
            },
            PreviewPart {
                start: 15.0,
                end: 25.0,
                segments: vec![
                    segment(15.0, 17.0, "겹친 발언"),
                    segment(20.0, 22.0, "뒷부분"),
                ],
            },
        ];
        let mut gaps = Vec::new();
        let result = merge_preview(parts, 27.0, |start, end| {
            gaps.push((start, end));
            Ok(vec![segment(0.0, end - start, "보충 전사")])
        })?
        .expect("parts should be reused");
        assert_eq!(gaps, [(8.0, 17.0), (24.0, 27.0)]);
        assert_eq!(
            result
                .iter()
                .map(|part| (part.id, part.start, part.end, part.text.as_str()))
                .collect::<Vec<_>>(),
            [
                (1, 2.0, 4.0, "앞부분"),
                (2, 8.0, 17.0, "보충 전사"),
                (3, 20.0, 22.0, "뒷부분"),
                (4, 24.0, 27.0, "보충 전사"),
            ]
        );
        assert!(merge_preview(Vec::new(), 27.0, |_, _| unreachable!())?.is_none());
        Ok(())
    }

    #[test]
    #[ignore = "requires FFmpeg, Whisper Turbo, Silero VAD and a Korean audio fixture"]
    fn processes_audio_offline() -> Result<()> {
        let scratch = tempfile::tempdir()?;
        let store = Store::new(scratch.path().join("app-data"))?;
        let pack = PathBuf::from(std::env::var("MEETING_TEST_MODEL_PACK")?);
        let audio = PathBuf::from(std::env::var("MEETING_TEST_AUDIO")?);
        let engines = PathBuf::from(std::env::var("MEETING_ENGINE_DIR")?);
        store.install_models(&pack)?;
        let models = store.models()?.ok_or("model pack was not installed")?;
        let wav = scratch.path().join("preview-source.wav");
        let cancelled = AtomicBool::new(false);
        let control = JobControl {
            cancelled: &cancelled,
            progress: None,
        };
        normalize_audio(
            Some(engines.join("ffmpeg")),
            audio.to_str().unwrap(),
            &wav,
            control,
        )?;
        let detected = preview_speech(
            engines.join(VAD_ENGINE),
            &engines.join(VAD_MODEL),
            &wav,
            control,
        )?;
        assert!(!detected.is_empty());
        let adjusted = scratch.path().join("adjusted.wav");
        convert_audio(
            Some(engines.join("ffmpeg")),
            wav.as_os_str(),
            &adjusted,
            Some(FINAL_AUDIO_FILTER),
            control,
        )?;
        let mut before = hound::WavReader::open(&wav)?;
        let mut after = hound::WavReader::open(&adjusted)?;
        assert_eq!(before.spec(), after.spec());
        assert_eq!(before.duration(), after.duration());
        let before = before.samples::<i16>().collect::<hound::Result<Vec<_>>>()?;
        let after = after.samples::<i16>().collect::<hound::Result<Vec<_>>>()?;
        assert!(after.iter().any(|sample| *sample != 0));
        assert!(after.iter().all(|sample| sample.unsigned_abs() <= 29165));
        assert!(after
            .iter()
            .zip(&before)
            .any(|(adjusted, original)| adjusted.unsigned_abs() > original.unsigned_abs()));
        let samples = hound::WavReader::open(wav)?
            .samples::<i16>()
            .take(5 * 16000)
            .collect::<hound::Result<Vec<_>>>()?;
        let preview = transcribe_preview(
            |name| Some(engines.join(name)),
            &models,
            PreviewChunk {
                samples,
                sample_rate: 16000,
                first_sample: 5 * 16000,
            },
            control,
        )?;
        assert!(!preview.segments.is_empty());
        assert!(preview
            .segments
            .iter()
            .all(|segment| segment.start >= 5.0 && segment.end <= 10.0));
        let meeting = store.import_audio(&audio, "queued")?;
        assert!(engines.join(VAD_MODEL).is_file());
        let preview_start = preview.start;
        process(
            |name| (ENGINES.contains(&name) || name == VAD_MODEL).then(|| engines.join(name)),
            &store,
            &meeting,
            &models,
            false,
            PreviewTranscript {
                model: Some(models.whisper.clone()),
                parts: vec![PreviewPart {
                    segments: vec![test_segment(5.0, 6.0, "임시 전사 표식")],
                    ..preview
                }],
            },
            control,
        )?;
        let result = store.list()?.remove(0);
        assert_eq!(result.status, "ready");
        assert!(result.duration > 0.0);
        assert!(!result.segments.is_empty());
        assert!(result.segments[0].start < preview_start);
        assert!(result
            .segments
            .iter()
            .all(|segment| segment.text != "임시 전사 표식"));
        println!(
            "Audio duration: {:.1}s; {} segments",
            result.duration,
            result.segments.len()
        );

        let meeting = store.import_audio(&audio, "queued")?;
        use crate::transcript_dictionary::{Dictionary, Rule};
        store.set_transcript_dictionary(Dictionary {
            max_distance: 1,
            rules: vec![Rule {
                aliases: vec!["재사용 검증".into(), "재사용 확인".into()],
                replacement: "사전 검증".into(),
            }],
        })?;
        let cached = Segment {
            id: 99,
            start: 0.5,
            end: 1.0,
            text: "재사용 검정".into(),
        };
        process(
            |name| ENGINES.contains(&name).then(|| engines.join(name)),
            &store,
            &meeting,
            &models,
            false,
            PreviewTranscript {
                model: Some(models.whisper.clone()),
                parts: vec![PreviewPart {
                    start: 0.0,
                    end: 5.0,
                    segments: vec![cached],
                }],
            },
            control,
        )?;
        let result = store
            .list()?
            .into_iter()
            .find(|item| item.id == meeting.id)
            .unwrap();
        assert_eq!(result.status, "ready");
        assert_eq!(result.segments[0].text, "사전 검증");
        assert_eq!(result.segments[0].id, 1);
        assert_eq!(result.segments[0].start, 0.5);
        assert_eq!(result.segments[0].end, 1.0);
        assert!(result
            .segments
            .iter()
            .skip(1)
            .any(|segment| segment.start >= 4.0));
        Ok(())
    }
}
