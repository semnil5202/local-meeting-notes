import { useCallback, useEffect, useEffectEvent, useId, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { convertFileSrc, invoke, isTauri } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { open } from '@tauri-apps/plugin-dialog';
import Icon from './Icon';
import SettingsPage, { useAccent } from './SettingsPage';
import DeleteRecordingDialog from './DeleteRecordingDialog';
import MeetingCopyActions, { defaultSummaryPrompt, loadSummaryPrompt, summaryPromptKey } from './MeetingCopyActions';
import MeetingNote from './MeetingNote';
import { speakersBusy, type Diarization } from './speakerLabels';
import SpeakerChangeDialog, { type SpeakerChange, type SpeakerSelection } from './SpeakerChangeDialog';
import SpeakerCountDropdown from './SpeakerCountDropdown';
import TranscriptTurn, { groupTranscript, type DisplayTurn, type Segment, type TranscriptEdit } from './TranscriptTurn';
import { alignTranscriptEdit, groupLiveTranscript, joinTranscriptText } from './transcriptText';
import { findTranscriptMatches, TranscriptHighlight } from './transcriptSearch';

type Status = 'recording' | 'waiting' | 'queued' | 'transcribing' | 'ready' | 'failed';
type Meeting = {
  id: string;
  title: string;
  note: string;
  speakerCount: number | null;
  createdAt: number;
  original: string;
  duration: number;
  status: Status;
  error: string | null;
  segments: Segment[];
  diarization: Diarization;
};
type Overview = {
  meetings: Meeting[]; modelsReady: boolean; missingEngines: string[];
  speakerModelsReady: boolean; speakerEngineReady: boolean;
  recordingStatus: 'idle' | 'recording' | 'saved'; recordingElapsed: number;
  processingProgress: { meetingId: string; stage: 'transcript' | 'speakers'; percent: number }[];
};
type Task = 'import' | 'models' | 'process' | 'record' | 'speakers' | 'speaker-pack' | 'delete';
type TitleEdit = { original: string; text: string };
type TranscriptDraft = { title: TitleEdit; turns: Record<number, { turn: DisplayTurn; text: string }> };
const initial: Overview = {
  meetings: [], modelsReady: false, missingEngines: [], speakerModelsReady: false,
  speakerEngineReady: false, recordingStatus: 'idle', recordingElapsed: 0, processingProgress: [],
};
const statusLabels: Record<Exclude<Status, 'ready' | 'failed'>, string> = {
  recording: '녹음 중', waiting: '처리 대기', queued: '전사 대기 중', transcribing: '전사 중',
};
const dateLabel = new Intl.DateTimeFormat('ko-KR', { year: 'numeric', month: 'short', day: 'numeric' });

function clock(seconds: number) {
  const whole = Math.floor(seconds);
  const two = (value: number) => String(value).padStart(2, '0');
  const minutes = Math.floor(whole / 60);
  return minutes >= 60
    ? two(Math.floor(minutes / 60)) + ':' + two(minutes % 60) + ':' + two(whole % 60)
    : two(minutes) + ':' + two(whole % 60);
}

function MeetingProgressSpinner({ size = 11 }: { size?: number }) {
  return <span className="meeting-progress-spinner" style={{ width: size, height: size }} aria-hidden="true" />;
}

function MeetingListStatus({ meeting, recording }: { meeting: Meeting; recording: boolean }) {
  const { status, diarization } = meeting;
  const isRecording = status === 'recording' && recording;
  let label: string;
  if (isRecording) label = statusLabels.recording;
  else if (status === 'queued' || status === 'transcribing') label = statusLabels[status];
  else if (status === 'ready' && speakersBusy(diarization)) {
    label = diarization.status === 'queued' ? '참여자 분리 대기 중' : '참여자 분리 중';
  } else return null;

  return (
    <span className="meeting-list-status" title={label}>
      <span aria-hidden="true">·</span>
      {isRecording
        ? <span className="meeting-recording-dot" aria-hidden="true" />
        : <MeetingProgressSpinner size={8} />}
      <span className="sr-only">{label}</span>
    </span>
  );
}

function RetryStatus({ title, disabled, onRetry }: {
  title: string;
  disabled: boolean;
  onRetry: () => void;
}) {
  return (
    <span className="meeting-status">
      <span className="meeting-failure" role="status">{title} 실패</span>
      <span aria-hidden="true">-</span>
      <button className="meeting-retry" type="button" disabled={disabled}
        aria-label={`${title} 다시 시도`} onClick={onRetry}>
        <Icon name="retry" />다시 시도
      </button>
    </span>
  );
}

export default function App() {
  const [data, setData] = useState(initial);
  const [transcriptDrafts, setTranscriptDrafts] = useState<Record<string, TranscriptDraft>>({});
  const [noteEditor, setNoteEditor] = useState<{ id: string; text: string }>();
  const [savingNote, setSavingNote] = useState(false);
  const [noteError, setNoteError] = useState('');
  const noteSavePending = useRef(false);
  const [activeId, setActiveId] = useState<string>();
  const [query, setQuery] = useState('');
  const [settingsOpen, setSettingsOpen] = useState(false);
  const [summaryPrompt, setSummaryPrompt] = useState(loadSummaryPrompt);
  const [deleteTarget, setDeleteTarget] = useState<Pick<Meeting, 'id' | 'title'>>();
  const [deleteError, setDeleteError] = useState('');
  const [task, setTask] = useState<Task>();
  const recordingPending = useRef(false);
  const [error, setError] = useState('');
  const requestId = useRef(0);
  const settingsTrigger = useRef<HTMLButtonElement>(null);
  const accentSettings = useAccent();
  const desktop = isTauri();
  const selected = data.meetings.find((entry) => entry.id === activeId) ?? data.meetings[0];
  const recording = data.recordingStatus === 'recording';
  const recordingLabel = task === 'record' ? '처리 중…'
    : recording ? '녹음 종료' : data.recordingStatus === 'saved' ? '녹음 저장 재시도' : '녹음 시작';
  const importLabel = task === 'import' ? '가져오는 중…' : '녹음 가져오기';
  const working = recording || data.meetings.some((entry) =>
    ['queued', 'transcribing'].includes(entry.status) || speakersBusy(entry.diarization));
  const transcriptRunning = data.meetings.some((entry) => entry.status === 'transcribing');
  const setupNeeded = !data.modelsReady || data.missingEngines.length > 0;

  const refresh = useCallback(async () => {
    if (!desktop) return;
    const id = ++requestId.current;
    const result = await invoke<Overview>('overview');
    if (id === requestId.current) setData(result);
  }, [desktop]);

  useEffect(() => {
    void refresh().catch((reason: unknown) => setError(String(reason)));
  }, [refresh]);

  useEffect(() => {
    if (!desktop) return;
    const subscription = listen('processing-state-changed', () => {
      void refresh().catch((reason: unknown) => setError(String(reason)));
    });
    void subscription.catch((reason: unknown) => setError(String(reason)));
    return () => { void subscription.then((unsubscribe) => unsubscribe(), () => undefined); };
  }, [desktop, refresh]);

  const onMenuBarRecording = useEffectEvent((status: Overview['recordingStatus']) => {
    if (!task && data.recordingStatus === status) void toggleRecording();
  });

  useEffect(() => {
    if (!desktop) return;
    const subscription = listen<Overview['recordingStatus']>('menu-bar-recording', ({ payload }) => onMenuBarRecording(payload));
    void subscription.catch((reason: unknown) => setError(String(reason)));
    return () => { void subscription.then((unsubscribe) => unsubscribe(), () => undefined); };
  }, [desktop]);

  useEffect(() => {
    if (!working) return;
    const timer = window.setInterval(() => {
      void refresh().catch((reason: unknown) => setError(String(reason)));
    }, 1400);
    return () => window.clearInterval(timer);
  }, [refresh, working]);

  async function perform(kind: NonNullable<typeof task>, action: () => Promise<void>) {
    setTask(kind);
    setError('');
    try {
      if (!desktop) throw new Error('파일 작업은 macOS 데스크톱 앱에서 실행할 수 있습니다.');
      await action();
      await refresh();
    } catch (reason) {
      setError(reason instanceof Error ? reason.message : String(reason));
      await refresh().catch(() => undefined);
    } finally {
      setTask(undefined);
    }
  }

  async function saveAndCloseNote() {
    if (noteSavePending.current) return false;
    if (!noteEditor) return true;
    const { id, text } = noteEditor;
    noteSavePending.current = true;
    setSavingNote(true);
    setNoteError('');
    try {
      if (text !== data.meetings.find((entry) => entry.id === id)?.note) {
        await invoke('save_meeting_note', { id, note: text });
        ++requestId.current;
        setData((current) => ({
          ...current,
          meetings: current.meetings.map((entry) => entry.id === id ? { ...entry, note: text } : entry),
        }));
      }
      setNoteEditor(undefined);
      return true;
    } catch (reason) {
      setNoteError(reason instanceof Error ? reason.message : String(reason));
      return false;
    } finally {
      noteSavePending.current = false;
      setSavingNote(false);
    }
  }

  async function withNoteSaved(action?: () => void) {
    if (await saveAndCloseNote()) action?.();
  }

  function importFile() {
    return perform('import', async () => {
      const path = await open({ title: '녹음 가져오기', filters: [{ name: '오디오', extensions: ['m4a', 'mp3', 'wav'] }] });
      if (!path) return;
      if (!await saveAndCloseNote()) return;
      const entry = await invoke<Meeting>('import_audio', { path });
      selectImported(entry);
    });
  }

  function selectImported(entry: Meeting) {
    setData((current) => ({ ...current, meetings: [entry, ...current.meetings.filter((meeting) => meeting.id !== entry.id)] }));
    setQuery('');
    setActiveId(entry.id);
    setSettingsOpen(false);
  }

  async function deleteRecording(id: string) {
    setTask('delete');
    setDeleteError('');
    try {
      await invoke('delete_meeting', { id });
      ++requestId.current;
      setData((current) => ({ ...current, meetings: current.meetings.filter((entry) => entry.id !== id) }));
      setTranscriptDrafts(({ [id]: _removed, ...remaining }) => remaining);
      setActiveId((current) => current === id ? undefined : current);
      setDeleteTarget(undefined);
    } catch (reason) {
      setDeleteError(reason instanceof Error ? reason.message : String(reason));
    } finally {
      await refresh().catch(() => undefined);
      setTask(undefined);
    }
  }

  async function toggleRecording() {
    if (recordingPending.current) return;
    recordingPending.current = true;
    await perform('record', async () => {
      const canLeave = await saveAndCloseNote();
      if (data.recordingStatus !== 'idle') {
        const entry = await invoke<Meeting>('stop_recording');
        if (canLeave) selectImported(entry);
        return;
      }
      if (!canLeave) return;
      const now = new Date();
      const date = new Intl.DateTimeFormat('ko-KR', {
        year: 'numeric', month: '2-digit', day: '2-digit',
        hour: '2-digit', minute: '2-digit', second: '2-digit', hourCycle: 'h23',
      }).format(now);
      const entry = await invoke<Meeting>('start_recording', { title: '새 녹음 ' + date.replaceAll(':', '-') });
      selectImported(entry);
      setData((current) => ({ ...current, recordingStatus: 'recording', recordingElapsed: 0 }));
    }).finally(() => { recordingPending.current = false; });
  }

  function installSpeakerPack() {
    return perform('speaker-pack', async () => {
      const path = await open({ directory: true, title: '참여자 모델 팩 폴더 선택' });
      if (path) await invoke('install_speaker_pack', { path });
    });
  }

  function installModels() {
    return perform('models', async () => {
      const path = await open({ directory: true, title: 'manifest.json이 있는 모델 팩 폴더 선택' });
      if (path) await invoke('install_model_pack', { path });
    });
  }

  const filtered = data.meetings.filter((entry) => entry.title.toLowerCase().includes(query.trim().toLowerCase()));

  return (
    <div className="workspace">
      <aside className="sidebar" aria-label="회의 목록">
        <div className="brand">
          <Icon name="waveform" />
          <strong>Sotes</strong>
          <button type="button" ref={settingsTrigger} className="settings-trigger"
            aria-label="설정" title="설정" aria-pressed={settingsOpen}
            onClick={() => void withNoteSaved(() => setSettingsOpen((open) => !open))}>
            <Icon name="settings" />
          </button>
        </div>
        <div className="library">
          <h2>회의 목록 <span>{data.meetings.length}</span></h2>
          <label className="search">
            <Icon name="search" />
            <input aria-label="제목 검색" placeholder="제목 검색" value={query} onChange={(event) => setQuery(event.target.value)} />
          </label>
          <div className="meeting-list">
            {filtered.map((entry) => (
              <div className="meeting-row" key={entry.id}>
                <button type="button" className="meeting-item"
                  aria-current={!settingsOpen && selected?.id === entry.id ? 'true' : undefined}
                  onClick={() => {
                    if (!settingsOpen && selected?.id === entry.id) return;
                    void withNoteSaved(() => {
                      setActiveId(entry.id);
                      setSettingsOpen(false);
                      setError('');
                    });
                  }}>
                  <span className="meeting-item-text">
                    <strong>{entry.title}</strong>
                    <small className="meeting-item-meta">
                      <span>{dateLabel.format(entry.createdAt)}</span>
                      {(entry.duration > 0 || entry.status === 'recording') && (
                        <span className="meeting-duration">· <time>{clock(entry.duration)}</time></span>
                      )}
                      <MeetingListStatus meeting={entry} recording={recording} />
                    </small>
                  </span>
                </button>
                <button type="button" className="meeting-delete" disabled={!desktop || !!task}
                  aria-label={`${entry.title} 삭제`} title="녹음 삭제"
                  onClick={() => {
                    const confirmDelete = () => { setDeleteError(''); setDeleteTarget(entry); };
                    if (selected?.id === entry.id) void withNoteSaved(confirmDelete);
                    else confirmDelete();
                  }}>
                  <Icon name="trash" />
                </button>
              </div>
            ))}
            {!filtered.length && query.trim() && <p className="list-empty">일치하는 회의가 없습니다.</p>}
          </div>
        </div>
        <div className="library-actions" role="group" aria-label="회의 목록 도구">
          <div className="library-action">
            <button className="library-icon button-recording" data-recording={recording || undefined}
              type="button" disabled={!!task} aria-label={recordingLabel} title={recordingLabel}
              onClick={() => void toggleRecording()}>
              <Icon name={recording ? 'stop' : 'microphone'} />
            </button>
            <span aria-hidden="true">{recording && task !== 'record' ? clock(data.recordingElapsed) + ' · 종료' : recordingLabel}</span>
          </div>
          <div className="library-action">
            <button className="library-icon library-import" type="button" disabled={!!task}
              aria-label={importLabel} title={importLabel} onClick={() => void importFile()}>
              <Icon name="import" />
            </button>
            <span aria-hidden="true">{importLabel}</span>
          </div>
        </div>
      </aside>

      <main className="main">
        <div className="content-shell">
          {error && <div role="alert" className="error-banner">{error}</div>}
          {!settingsOpen && setupNeeded && (
            <section className="setup" aria-label="오프라인 모델 준비">
              <div>
                <h2>{data.modelsReady ? '실행 엔진이 필요합니다' : '오프라인 모델 팩 설치'}</h2>
                <p>{data.missingEngines.length
                  ? '준비할 실행 엔진 · ' + data.missingEngines.join(', ')
                  : '전사에 필요한 로컬 모델 팩 폴더를 선택하세요.'}</p>
              </div>
              {!data.modelsReady && <button className="button button-outline" type="button" disabled={!!task} onClick={() => void installModels()}>
                {task === 'models' ? '모델 검증 중' : '모델 팩 선택'}
              </button>}
            </section>
          )}
          {settingsOpen ? (
            <SettingsPage {...accentSettings} prompt={summaryPrompt} defaultPrompt={defaultSummaryPrompt}
              speakerSetup={!data.speakerModelsReady || !data.speakerEngineReady ? {
                modelReady: data.speakerModelsReady, engineReady: data.speakerEngineReady, busy: !!task,
                installing: task === 'speaker-pack', onInstall: () => void installSpeakerPack(),
              } : undefined}
              onSavePrompt={(value) => {
                if (value === defaultSummaryPrompt) window.localStorage.removeItem(summaryPromptKey);
                else window.localStorage.setItem(summaryPromptKey, value);
                setSummaryPrompt(value);
              }}
              onClose={() => { setSettingsOpen(false); settingsTrigger.current?.focus(); }} />
          ) : selected ? (
            <MeetingDetail
              key={selected.id}
              meeting={selected}
              summaryPrompt={summaryPrompt}
              canProcess={!setupNeeded && !task}
              onProcess={() => void perform('process', () => invoke('start_processing', { id: selected.id }))}
              recording={recording}
              previewReady={!setupNeeded}
              transcriptRunning={transcriptRunning}
              processingProgress={data.processingProgress}
              speakerBusy={!!task}
              onRetrySpeakers={() => void perform('speakers', () => invoke('start_speaker_analysis', { id: selected.id }))}
              onSaveSpeakerCount={async (count, replaceManual) => {
                await invoke('set_speaker_count', { id: selected.id, count, replaceManual });
                await refresh();
              }}
              onRenameParticipant={async (participantId, name) => {
                await invoke('rename_speakers', { id: selected.id, names: { [participantId]: name } });
                await refresh();
              }}
              transcriptDraft={transcriptDrafts[selected.id]}
              onEditTranscript={() => setTranscriptDrafts((current) => ({
                ...current,
                [selected.id]: { title: { original: selected.title, text: selected.title }, turns: {} },
              }))}
              onEditTitle={(text) => setTranscriptDrafts((current) => {
                const draft = current[selected.id];
                if (!draft) return current;
                return { ...current, [selected.id]: { ...draft, title: { ...draft.title, text } } };
              })}
              onEditText={(turn, text) => setTranscriptDrafts((current) => {
                const draft = current[selected.id];
                if (!draft) return current;
                const turns = { ...draft.turns };
                const original = turns[turn.startSegment.id]?.turn ?? turn;
                if (text === joinTranscriptText(original.segments)) delete turns[turn.startSegment.id];
                else turns[turn.startSegment.id] = { turn: original, text };
                return { ...current, [selected.id]: { ...draft, turns } };
              })}
              onCancelTranscript={() => setTranscriptDrafts((current) => {
                const next = { ...current };
                delete next[selected.id];
                return next;
              })}
              onSaveTranscript={async (blocks, title) => {
                await invoke('edit_transcript', { id: selected.id, blocks, title });
                await refresh();
              }}
              noteDraft={noteEditor?.id === selected.id ? noteEditor.text : undefined}
              noteError={noteError}
              savingNote={savingNote}
              canOpenNote={task !== 'import' && task !== 'record' && task !== 'delete'}
              onOpenNote={() => setNoteEditor({ id: selected.id, text: selected.note })}
              onEditNote={(text) => setNoteEditor({ id: selected.id, text })}
              afterSavingNote={withNoteSaved}
              onAssign={async (change) => {
                await invoke('assign_speaker', { id: selected.id, change });
                await refresh();
              }}
            />
          ) : (
            <section className="empty-workspace">
              <h1>저장된 회의가 없습니다</h1>
              <p>M4A, MP3 또는 WAV 파일을 가져와 전사를 시작하세요.</p>
            </section>
          )}
        </div>
      </main>
      {deleteTarget && (
        <DeleteRecordingDialog title={deleteTarget.title} error={deleteError} deleting={task === 'delete'}
          onCancel={() => setDeleteTarget(undefined)} onDelete={() => void deleteRecording(deleteTarget.id)} />
      )}
    </div>
  );
}

function MeetingDetail({
  meeting, summaryPrompt, canProcess, onProcess, recording, previewReady, transcriptRunning, processingProgress, speakerBusy,
  onRetrySpeakers, onRenameParticipant, onAssign, onSaveSpeakerCount,
  transcriptDraft, onEditTranscript, onEditTitle, onEditText, onCancelTranscript, onSaveTranscript,
  noteDraft, noteError, savingNote, canOpenNote, onOpenNote, onEditNote, afterSavingNote,
}: {
  meeting: Meeting;
  summaryPrompt: string;
  canProcess: boolean;
  onProcess: () => void;
  recording: boolean;
  previewReady: boolean;
  transcriptRunning: boolean;
  processingProgress: Overview['processingProgress'];
  speakerBusy: boolean;
  onRetrySpeakers: () => void;
  onSaveSpeakerCount: (count: number | null, replaceManual: boolean) => Promise<void>;
  onRenameParticipant: (id: number, name: string) => Promise<void>;
  onAssign: (change: SpeakerChange) => Promise<void>;
  transcriptDraft?: TranscriptDraft;
  onEditTranscript: () => void;
  onEditTitle: (text: string) => void;
  onEditText: (turn: DisplayTurn, text: string) => void;
  onCancelTranscript: () => void;
  onSaveTranscript: (blocks: TranscriptEdit[][], title?: TitleEdit) => Promise<void>;
  noteDraft?: string;
  noteError: string;
  savingNote: boolean;
  canOpenNote: boolean;
  onOpenNote: () => void;
  onEditNote: (note: string) => void;
  afterSavingNote: (action?: () => void) => Promise<void>;
}) {
  const audio = useRef<HTMLAudioElement>(null);
  const content = useRef<HTMLDivElement>(null);
  const transcriptPosition = useRef<{ turnId: string; offset: number } | null>(null);
  const followPreview = useRef(true);
  const live = meeting.status === 'recording';
  const liveParagraphs = useMemo(() => live ? groupLiveTranscript(meeting.segments) : [], [live, meeting.segments]);
  const liveWaiting = live && recording && previewReady && transcriptRunning;
  const liveTranscribing = live && recording && previewReady && !liveWaiting && meeting.segments.length > 0;
  const liveHelp = !recording ? '녹음 저장을 다시 시도해 주세요.'
    : !previewReady ? '모델 팩과 실행 엔진이 준비되면 저장한 녹음을 전사할 수 있습니다.'
      : liveWaiting ? '다른 회의의 전사가 끝나면 실시간 전사를 시작합니다.'
        : liveTranscribing ? null : '음성이 들어오면 전사문을 표시합니다.';
  const queuedTranscriptHelp = recording ? '현재 녹음이 끝나면 이 회의의 전사를 시작합니다.'
    : transcriptRunning ? '다른 회의의 전사가 끝나면 이 회의의 전사를 시작합니다.'
      : '곧 이 회의의 전사를 시작합니다.';
  const [speakerSelection, setSpeakerSelection] = useState<SpeakerSelection | null>(null);
  const [speakerCountOpen, setSpeakerCountOpen] = useState(false);
  const speakerCountTrigger = useRef<HTMLButtonElement>(null);
  const searchTrigger = useRef<HTMLButtonElement>(null);
  const searchInput = useRef<HTMLInputElement>(null);
  const searchId = useId();
  const [search, setSearch] = useState<{ query: string; index: number } | null>(null);
  const titleInput = useRef<HTMLTextAreaElement>(null);
  const [editingTurns, setEditingTurns] = useState<DisplayTurn[] | null>(null);
  const [time, setTime] = useState(0);
  const [mediaDuration, setMediaDuration] = useState(0);
  const [playing, setPlaying] = useState(false);
  const [mediaError, setMediaError] = useState('');
  const [savingTranscript, setSavingTranscript] = useState(false);
  const [transcriptError, setTranscriptError] = useState('');
  const noteTrigger = useRef<HTMLButtonElement>(null);
  const hasNote = Boolean(meeting.note.trim());
  const noteOpen = noteDraft !== undefined;
  const transcriptEdits = Object.values(transcriptDraft?.turns ?? {});
  const titleDraft = transcriptDraft?.title;
  const titleErrorId = useId();
  const titleChanged = !!titleDraft && titleDraft.text !== titleDraft.original && titleDraft.text.trim() !== titleDraft.original;
  const emptyTitle = !!titleDraft && !titleDraft.text.trim();
  const emptySegment = transcriptEdits.some((edit) => !edit.text.trim());
  const editingTranscript = transcriptDraft !== undefined;
  const canEditTranscript = meeting.status === 'ready' && meeting.segments.length > 0;
  const canSaveTranscript = !emptyTitle && !emptySegment && !savingTranscript
    && (titleChanged || (canEditTranscript && transcriptEdits.length > 0));
  const duration = mediaDuration || meeting.duration;
  const activeSegment = meeting.segments.find((segment) => time >= segment.start && time < segment.end);
  const activeSegmentId = playing || time > 0 ? activeSegment?.id : undefined;
  const { speakers, assignments, linked_segments } = meeting.diarization.labels;
  const hasManualSpeakerChanges = !!meeting.diarization.labels.manually_edited
    || Object.entries(speakers).some(([id, name]) => name !== `참여자 ${id}`);
  const labelsNeedReview = meeting.diarization.needsReview;
  const hasSpeakers = !labelsNeedReview && Object.keys(speakers).length > 0;
  const omitInferredFillers = meeting.status === 'ready' && !speakersBusy(meeting.diarization) && !labelsNeedReview;
  const groupedTurns = useMemo(() => groupTranscript(
    meeting.segments, hasSpeakers ? assignments : undefined, omitInferredFillers, linked_segments,
  ), [meeting.segments, hasSpeakers, assignments, omitInferredFillers, linked_segments]);
  const turns = editingTranscript ? editingTurns ?? groupedTurns : groupedTurns;
  const canSearch = !editingTranscript && (live ? liveParagraphs.length > 0 : turns.length > 0);
  const searchOpen = canSearch && search !== null;
  const searchQuery = searchOpen ? search.query : '';
  const searchMatches = useMemo(() => {
    if (!searchQuery.trim()) return findTranscriptMatches([], '');
    const groups = live ? liveParagraphs : turns.map((turn) =>
      turn.segments.map((segment) => ({ id: segment.id, text: segment.displayText })));
    return findTranscriptMatches(groups, searchQuery);
  }, [live, liveParagraphs, turns, searchQuery]);
  const activeMatch = searchOpen && searchMatches.count
    ? Math.min(search.index, searchMatches.count - 1) : undefined;
  const status = meeting.status;
  const transcribing = status === 'transcribing';
  const busy = status === 'queued' || status === 'transcribing';
  const separatingSpeakers = speakersBusy(meeting.diarization);
  const speakersFailed = meeting.diarization.status === 'failed' && meeting.segments.length > 0;
  const transcriptFailureReason = meeting.error?.startsWith('앱이 종료되어 처리가 중단되었습니다.')
    ? '앱이 종료되어 전사가 중단됐습니다.'
    : meeting.error || '전사 작업을 완료하지 못했습니다.';
  const activeStage = transcribing ? 'transcript'
    : meeting.diarization.status === 'running' ? 'speakers' : undefined;
  const processingPercent = processingProgress.find(
    (progress) => progress.meetingId === meeting.id && progress.stage === activeStage,
  )?.percent;
  const progressSuffix = processingPercent === undefined ? null : (
    <span className="processing-percent">- {processingPercent}%</span>
  );
  const canEditSpeaker = !labelsNeedReview && !busy && !speakerBusy && !separatingSpeakers;

  const closeSpeakerCount = useCallback((restoreFocus = true) => {
    setSpeakerCountOpen(false);
    if (restoreFocus) speakerCountTrigger.current?.focus();
  }, []);

  function openTranscriptSearch() {
    if (searchOpen) {
      searchInput.current?.focus();
      searchInput.current?.select();
      return;
    }
    void afterSavingNote(() => {
      closeSpeakerCount(false);
      setSearch({ query: '', index: 0 });
    });
  }

  function closeTranscriptSearch() {
    setSearch(null);
    searchTrigger.current?.focus({ preventScroll: true });
  }

  function stepSearch(direction: number) {
    const { count } = searchMatches;
    if (!count) return;
    setSearch((current) => current && {
      ...current, index: (Math.min(current.index, count - 1) + direction + count) % count,
    });
  }

  const onSearchShortcut = useEffectEvent((event: KeyboardEvent) => {
    if (event.defaultPrevented || event.isComposing || document.querySelector('dialog[open]')) return;
    if (canSearch && event.metaKey && !event.ctrlKey && !event.altKey && !event.shiftKey
      && event.key.toLowerCase() === 'f') {
      event.preventDefault();
      openTranscriptSearch();
    } else if (searchOpen && event.key === 'Escape') {
      event.preventDefault();
      closeTranscriptSearch();
    }
  });

  useEffect(() => {
    window.addEventListener('keydown', onSearchShortcut);
    return () => window.removeEventListener('keydown', onSearchShortcut);
  }, []);

  useLayoutEffect(() => {
    if (searchOpen) searchInput.current?.focus({ preventScroll: true });
  }, [searchOpen]);

  useLayoutEffect(() => {
    if (activeMatch === undefined) return;
    content.current?.querySelector(`[data-transcript-match="${activeMatch}"]`)
      ?.scrollIntoView({ block: 'nearest', inline: 'nearest' });
  }, [activeMatch, searchQuery]);

  useLayoutEffect(() => {
    if (editingTranscript) {
      titleInput.current?.focus();
      titleInput.current?.setSelectionRange(titleInput.current.value.length, titleInput.current.value.length);
    }
  }, [editingTranscript]);

  useLayoutEffect(() => {
    if (!editingTranscript) setEditingTurns(null);
    else if (canEditTranscript && editingTurns === null) setEditingTurns(groupedTurns);
  }, [editingTranscript, canEditTranscript, editingTurns, groupedTurns]);

  useLayoutEffect(() => {
    const saved = transcriptPosition.current;
    transcriptPosition.current = null;
    const viewport = content.current;
    if (!saved || !viewport) return;
    const turn = viewport.querySelector(`[data-turn-id="${saved.turnId}"]`);
    if (!turn) return;
    const rect = turn.getBoundingClientRect();
    const offset = Math.max(saved.offset, 1 - rect.height);
    viewport.scrollTop += rect.top - viewport.getBoundingClientRect().top - offset;
  }, [editingTranscript]);

  useEffect(() => {
    if (playing && activeSegmentId != null && !speakerSelection && !editingTranscript && !searchOpen) {
      content.current?.querySelector('button[aria-current="true"]')?.scrollIntoView({ block: 'nearest' });
    }
  }, [activeSegmentId, editingTranscript, playing, speakerSelection, searchOpen]);

  useEffect(() => {
    if (recording) audio.current?.pause();
  }, [recording]);

  useEffect(() => {
    const viewport = content.current;
    if (live && viewport && followPreview.current && !searchOpen) viewport.scrollTop = viewport.scrollHeight;
  }, [live, meeting.segments.length, searchOpen]);

  function seek(next: number, play = false) {
    const media = audio.current;
    if (!media || media.readyState === 0) return;
    media.currentTime = Math.max(0, Math.min(next, duration));
    setTime(media.currentTime);
    if (play) void media.play().catch(() => setMediaError('오디오를 재생할 수 없습니다.'));
  }

  function keepTranscriptPosition() {
    const viewport = content.current;
    if (!viewport || viewport.scrollTop <= 0) return;
    const { top, bottom } = viewport.getBoundingClientRect();
    for (const turn of viewport.querySelectorAll<HTMLElement>('[data-turn-id]')) {
      const rect = turn.getBoundingClientRect();
      if (rect.top >= bottom) break;
      if (rect.bottom > top && turn.dataset.turnId) {
        transcriptPosition.current = { turnId: turn.dataset.turnId, offset: rect.top - top };
        break;
      }
    }
  }

  function leaveTranscriptEdit() {
    keepTranscriptPosition();
    onCancelTranscript();
  }

  async function saveEditedTranscript() {
    if (!canSaveTranscript) return;
    setSavingTranscript(true);
    setTranscriptError('');
    try {
      const blocks = transcriptEdits.map(({ turn, text }) => alignTranscriptEdit(turn, text));
      await onSaveTranscript(blocks, titleChanged ? titleDraft : undefined);
      leaveTranscriptEdit();
    } catch (reason) {
      setTranscriptError(reason instanceof Error ? reason.message : String(reason));
    } finally {
      setSavingTranscript(false);
    }
  }

  function closeNote() {
    void afterSavingNote(() => noteTrigger.current?.focus());
  }

  return (
    <section className="detail" aria-label="회의 상세">
      <div className="detail-toolbar">
        <MeetingCopyActions meetingId={meeting.id} summaryPrompt={summaryPrompt} canCopyAudio={!live}
          canCopyTranscript={!live && !editingTranscript && turns.length > 0}
          getTranscript={() => turns.map(({ speaker, startSegment, segments }) => {
            const name = speaker != null ? speakers[speaker] : undefined;
            return `[${clock(startSegment.start)}]${name ? ` ${name}` : ''}\n${joinTranscriptText(segments)}`;
          }).join('\n\n')} />
      </div>
      <div className="detail-header">
        <div className="detail-meta">
          <span>{dateLabel.format(meeting.createdAt)}</span>
          {busy && (
            <span className="meeting-status meeting-progress" role="status">
              <MeetingProgressSpinner />
              {statusLabels[status]}
              {activeStage === 'transcript' && progressSuffix}
            </span>
          )}
          {status === 'failed' && <RetryStatus title="전사" disabled={!canProcess} onRetry={onProcess} />}
          {(status === 'recording' || status === 'waiting') && (
            <span className="meeting-status">{live && !recording ? '저장 대기' : statusLabels[status]}</span>
          )}
          {(liveWaiting || liveTranscribing) && (
            <span className="meeting-status meeting-progress" role="status">
              <MeetingProgressSpinner />
              {liveWaiting ? '전사 대기 중' : '전사 중'}
            </span>
          )}
          {status === 'ready' && separatingSpeakers && (
            <span className="meeting-status meeting-progress" role="status">
              <MeetingProgressSpinner />
              {meeting.diarization.status === 'queued'
                ? '참여자 분리 대기 중 - 다른 회의의 참여자 분리가 끝나면 시작합니다.'
                : '참여자 분리 중'}
              {activeStage === 'speakers' && progressSuffix}
            </span>
          )}
          {status === 'ready' && speakersFailed && !editingTranscript && (
            <RetryStatus title="참여자 분리" disabled={speakerBusy} onRetry={onRetrySpeakers} />
          )}
        </div>
        <div className="detail-title-row">
          <div className="detail-title-field">
            {titleDraft ? (
              <>
                <span aria-hidden="true">{titleDraft.text || '회의 제목'}</span>
                <textarea ref={titleInput} className="detail-title-input" rows={1} aria-label="회의 제목" placeholder="회의 제목"
                  aria-invalid={emptyTitle || undefined} aria-describedby={emptyTitle ? titleErrorId : undefined}
                  value={titleDraft.text} disabled={savingTranscript}
                  onKeyDown={(event) => {
                    if (event.key === 'Enter' && !event.nativeEvent.isComposing) event.preventDefault();
                  }}
                  onChange={(event) => onEditTitle(event.target.value.replace(/[\r\n]+/g, ' '))} />
              </>
            ) : <h1>{meeting.title}</h1>}
          </div>
          <div className="detail-title-actions" data-editable={(canEditTranscript && !editingTranscript) || undefined}>
            {editingTranscript ? (
              <div className="transcript-edit-actions" role="group" aria-label="전사문 편집">
                <button type="button" className="button button-primary" onClick={() => void saveEditedTranscript()}
                  disabled={!canSaveTranscript} aria-busy={savingTranscript}>저장</button>
                <button type="button" className="button button-outline" disabled={savingTranscript} onClick={() => {
                  setTranscriptError('');
                  leaveTranscriptEdit();
                }}>취소</button>
              </div>
            ) : <>
              <button type="button" ref={searchTrigger} className="detail-icon-button transcript-find-trigger" aria-label="전사문 검색"
                title="전사문 검색 (⌘F)" aria-keyshortcuts="Meta+F" aria-expanded={searchOpen}
                aria-controls={searchOpen ? searchId : undefined} disabled={!canSearch}
                onClick={searchOpen ? closeTranscriptSearch : openTranscriptSearch}>
                <Icon name="search" />
              </button>
              <button type="button" ref={noteTrigger} className="detail-icon-button meeting-note-trigger"
                aria-label={hasNote ? '저장된 메모 열기' : '메모 추가'} title={hasNote ? '저장된 메모 열기' : '메모 추가'}
                aria-expanded={noteOpen} aria-controls={noteOpen ? 'meeting-note' : undefined}
                disabled={!noteOpen && !canOpenNote}
                onClick={noteOpen ? undefined : (event) => {
                  event.stopPropagation();
                  onOpenNote();
                }}>
                <Icon name="note" />
                {hasNote && <span className="meeting-note-dot" aria-hidden="true" />}
              </button>
              <div className="speaker-count-anchor">
                <button type="button" ref={speakerCountTrigger} className="detail-icon-button" aria-label="참여자 수"
                  title={meeting.speakerCount == null ? '참여자 수 · 자동 감지' : `참여자 수 · ${meeting.speakerCount}명`}
                  aria-haspopup="dialog" aria-expanded={speakerCountOpen}
                  aria-controls={speakerCountOpen ? 'speaker-count-dropdown' : undefined}
                  onClick={() => speakerCountOpen ? closeSpeakerCount() : void afterSavingNote(() => setSpeakerCountOpen(true))}>
                  <Icon name="person" />
                </button>
                {speakerCountOpen && <SpeakerCountDropdown count={meeting.speakerCount ?? null} onClose={closeSpeakerCount}
                  hasManualChanges={hasManualSpeakerChanges} onSave={onSaveSpeakerCount} />}
              </div>
              <button type="button" className="detail-icon-button"
                aria-label={canEditTranscript ? '전사문 편집' : '회의 제목 편집'}
                title={canEditTranscript ? '제목과 전사문 편집' : '회의 제목 편집'}
                onClick={() => void afterSavingNote(() => {
                  setSearch(null);
                  closeSpeakerCount(false);
                  keepTranscriptPosition();
                  audio.current?.pause();
                  onEditTranscript();
                })}>
                <Icon name="pencil" />
              </button>
            </>}
          </div>
          {!editingTranscript && noteOpen && <MeetingNote value={noteDraft} error={noteError} saving={savingNote}
            onChange={onEditNote} onClose={closeNote} onDismiss={() => void afterSavingNote()} />}
        </div>
        {searchOpen && <div id={searchId} className="transcript-find" role="search" aria-label="전사문 내 검색">
          <input type="text" ref={searchInput} aria-label="전사문 검색어" placeholder="전사문 검색"
            value={search.query}
            onChange={(event) => setSearch({ query: event.target.value, index: 0 })}
            onKeyDown={(event) => {
              if (event.key !== 'Enter' || event.nativeEvent.isComposing) return;
              event.preventDefault();
              stepSearch(event.shiftKey ? -1 : 1);
            }} />
          <span role="status" className="transcript-find-count">
            {searchQuery.trim() ? (activeMatch === undefined ? '결과 없음' : `${activeMatch + 1} / ${searchMatches.count}`) : ''}
          </span>
          <button type="button" className="transcript-find-previous" aria-label="이전 검색 결과" title="이전 결과 (Shift+Enter)"
            disabled={!searchMatches.count} onClick={() => stepSearch(-1)}><Icon name="chevron" /></button>
          <button type="button" aria-label="다음 검색 결과" title="다음 결과 (Enter)"
            disabled={!searchMatches.count} onClick={() => stepSearch(1)}><Icon name="chevron" /></button>
          <button type="button" aria-label="전사문 검색 닫기" title="검색 닫기 (Esc)"
            onClick={closeTranscriptSearch}><Icon name="close" /></button>
        </div>}
        {emptyTitle && <p id={titleErrorId} className="field-error" role="alert">회의 제목을 입력해 주세요.</p>}
      </div>
      {editingTranscript && transcriptError && <p className="error-banner" role="alert">{transcriptError}</p>}
      <div className="detail-content" ref={content} onScroll={(event) => {
        const viewport = event.currentTarget;
        followPreview.current = viewport.scrollHeight - viewport.scrollTop - viewport.clientHeight < 48;
      }}>
        {status === 'failed' && <p className="detail-empty" role="status">{transcriptFailureReason}</p>}
        {status === 'waiting' && (
          <div className="job-message">
            <p>{meeting.error ?? '원본을 저장했습니다. 모델과 실행 엔진이 준비되면 처리할 수 있습니다.'}</p>
            <button type="button" className="button button-outline" disabled={!canProcess} onClick={onProcess}>
              전사 시작
            </button>
          </div>
        )}
        {live ? (
          <div aria-label="녹음 중 전사">
            {liveHelp && <p className="detail-empty" role="status">{liveHelp}</p>}
            {meeting.segments.length > 0 && (
              <div className="live-transcript" aria-live="polite" aria-relevant="additions">
                {liveParagraphs.map((paragraph) => (
                  <p className="live-paragraph" key={paragraph[0].id}>
                    <time dateTime={`PT${Math.floor(paragraph[0].start)}S`}>{clock(paragraph[0].start)}</time>
                    <span>{paragraph.map((segment, index) => (
                      <span key={segment.id}>{index > 0 && ' '}<TranscriptHighlight text={segment.text}
                        matches={searchMatches.bySegment.get(segment.id)} active={activeMatch} /></span>
                    ))}</span>
                  </p>
                ))}
              </div>
            )}
          </div>
        ) : meeting.segments.length ? (
          <div className="transcript" aria-label="타임스탬프 전사문">
            {!turns.length && <p className="detail-empty">표시할 전사 구간이 없습니다.</p>}
            {turns.map((turn, index) => {
              const { startSegment: first, endSegment: last, speaker } = turn;
              const speakerName = speaker != null ? speakers[speaker] : undefined;
              return <TranscriptTurn key={first.id} time={clock(first.start)} turn={turn}
                speakerName={speakerName}
                searchMatches={searchMatches.bySegment} activeMatch={activeMatch}
                continuation={speaker != null && turns[index - 1]?.speaker === speaker}
                activeSegmentId={activeSegmentId} onPlay={(start) => seek(start, true)}
                editor={canEditTranscript && transcriptDraft ? {
                  text: transcriptDraft.turns[first.id]?.text,
                  onChange: (text) => onEditText(turn, text),
                  saving: savingTranscript,
                } : undefined}
                onSpeaker={canEditSpeaker && !editingTranscript ? (anchor) => setSpeakerSelection({ anchor, source: speaker ?? null,
                  firstSegment: first.id, lastSegment: last.id }) : undefined} />;
            })}
          </div>
        ) : !transcribing && status !== 'failed' && <p className="detail-empty" role={busy ? 'status' : undefined}>
          {busy ? queuedTranscriptHelp : '표시할 전사 구간이 없습니다.'}
        </p>
        }
      </div>
      {speakerSelection && <SpeakerChangeDialog selection={speakerSelection} speakers={speakers}
        onChange={onAssign} onRename={onRenameParticipant} onClose={() => setSpeakerSelection(null)} />}
      {mediaError && <p className="media-error" role="alert">{mediaError}</p>}
      {!live && <div className="player" aria-label="원본 오디오 플레이어">
        <audio ref={audio} src={convertFileSrc(meeting.original)} preload="metadata"
          onLoadedMetadata={(event) => {
            const length = event.currentTarget.duration;
            if (Number.isFinite(length)) setMediaDuration(length);
            setMediaError('');
          }}
          onTimeUpdate={(event) => setTime(event.currentTarget.currentTime)}
          onPlay={() => setPlaying(true)} onPause={() => setPlaying(false)} onEnded={() => setPlaying(false)}
          onError={() => setMediaError('원본 오디오를 열 수 없습니다.')} />
        <div className="timeline">
          <time>{clock(time)}</time>
          <input type="range" aria-label="재생 위치" aria-valuetext={clock(time)} min={0} max={duration || 1}
            step={0.1} value={Math.min(time, duration)} disabled={!duration} onChange={(event) => seek(Number(event.target.value))} />
          <time>{clock(duration)}</time>
        </div>
        <div className="transport-controls">
          <button type="button" className="skip-button" aria-label="10초 뒤로" disabled={!duration} onClick={() => seek(time - 10)}>−10초</button>
          <button type="button" className="play" aria-label={playing ? '일시 정지' : '재생'} disabled={!!mediaError} onClick={() => {
            if (playing) audio.current?.pause();
            else void audio.current?.play().catch(() => setMediaError('오디오를 재생할 수 없습니다.'));
          }}><Icon name={playing ? 'pause' : 'play'} /></button>
          <button type="button" className="skip-button" aria-label="10초 앞으로" disabled={!duration} onClick={() => seek(time + 10)}>+10초</button>
        </div>
      </div>}
    </section>
  );
}
