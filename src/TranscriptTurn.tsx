import { Fragment, useId } from 'react';
import Icon from './Icon';
import { SpeakerAvatar } from './SpeakerChangeDialog';
import { formatTranscriptTurn, isFillerOnly, joinTranscriptText } from './transcriptText';
import { TranscriptHighlight, type MatchPart } from './transcriptSearch';

export type Segment = { id: number; start: number; end: number; text: string };
export type DisplaySegment = Segment & { displayText: string };
export type TranscriptEdit = { id: number; original: string; text: string };
type Turn = { speaker?: number; segments: Segment[] };
const continuationGap = 1.4;
export type DisplayTurn = {
  speaker?: number;
  startSegment: Segment;
  endSegment: Segment;
  segments: DisplaySegment[];
};

export function groupTranscript(
  segments: Segment[], assignments: Record<number, number> | undefined, omitInferredFillers: boolean,
  linkedSegments: number[] | undefined,
): DisplayTurn[] {
  const linked = new Set(linkedSegments);
  const turns: Turn[] = [];
  for (const segment of segments) {
    const speaker = assignments?.[segment.id];
    const turn = turns.at(-1);
    const previous = turn?.segments.at(-1);
    if (turn && previous && turn.speaker === speaker && linked.has(segment.id) === linked.has(previous.id)
      && segment.start - previous.end <= continuationGap
      && segment.end - turn.segments[0].start <= 14) {
      turn.segments.push(segment);
    } else {
      turns.push({ speaker, segments: [segment] });
    }
  }
  return turns.flatMap(({ speaker, segments }) => {
    // Keep the existing cleanup for fillers that received an inferred participant.
    const content = omitInferredFillers
      ? segments.filter((segment) => (speaker != null && !linked.has(segment.id)) || !isFillerOnly(segment.text))
      : segments;
    const visible = content.filter((segment) => segment.text.trim());
    if (!visible.length) return [];
    const formatted = formatTranscriptTurn(visible.map((segment) => segment.text));
    return [{
      speaker,
      startSegment: content[0],
      endSegment: content[content.length - 1],
      segments: visible.map((segment, index) => ({ ...segment, displayText: formatted[index] })),
    }];
  });
}

export default function TranscriptTurn({
  time, turn, speakerName, continuation, activeSegmentId, onPlay, onSpeaker, editor, searchMatches, activeMatch,
}: {
  time: string;
  turn: DisplayTurn;
  speakerName?: string;
  continuation: boolean;
  activeSegmentId?: number;
  onPlay: (start: number) => void;
  onSpeaker?: (anchor: HTMLElement) => void;
  editor?: { text?: string; onChange: (text: string) => void; saving: boolean };
  searchMatches: ReadonlyMap<number, MatchPart[]>;
  activeMatch?: number;
}) {
  const { startSegment, segments, speaker } = turn;
  const text = editor?.text ?? joinTranscriptText(segments);
  const emptyText = !text.trim();
  const textErrorId = useId();
  const inline = continuation || !speakerName;
  return (
    <div className="transcript-turn" data-continuation={continuation || undefined} data-inline={inline || undefined} data-editing={!!editor || undefined} data-turn-id={startSegment.id}>
      <div className="turn-content">
        <div className="turn-header">
          {inline ? (onSpeaker && (
            <button className="turn-edit" type="button" aria-haspopup="dialog"
              aria-label={`${time} 구간의 참여자 변경`} onClick={(event) => onSpeaker(event.currentTarget)}>
              <Icon name="chevron" />
            </button>
          )) : onSpeaker ? <button className="turn-speaker" type="button" aria-haspopup="dialog"
            aria-label={`${speakerName}, ${time} 구간의 참여자 변경`} onClick={(event) => onSpeaker(event.currentTarget)}>
            <SpeakerAvatar id={speaker} name={speakerName} /><span>{speakerName}</span><Icon name="chevron" />
          </button> : speakerName && <span className="turn-speaker"><SpeakerAvatar id={speaker} name={speakerName} />{speakerName}</span>}
          <button className="turn-time" type="button" aria-label={time + ' 재생'} onClick={() => onPlay(startSegment.start)}>
            <time>{time}</time>
          </button>
        </div>
        {editor ? (
          <div className="turn-editor">
            <div className="turn-edit-field">
              <span aria-hidden="true">{text}{'\u200B'}</span>
              <textarea value={text} rows={1} disabled={editor.saving}
                aria-label={`${speakerName ? speakerName + ' ' : ''}${time} 구간 전사문`}
                aria-invalid={emptyText || undefined} aria-describedby={emptyText ? textErrorId : undefined}
                onChange={(event) => editor.onChange(event.target.value)} />
            </div>
            {emptyText && <p id={textErrorId} className="field-error" role="alert">전사 내용을 입력해 주세요.</p>}
          </div>
        ) : <p className="turn-text">
          {segments.map((segment, index) => (
            <Fragment key={segment.id}>
              {index > 0 && ' '}
              <button type="button" data-segment-id={segment.id}
                aria-current={segment.id === activeSegmentId ? 'true' : undefined}
                onClick={() => onPlay(segment.start)}><span><TranscriptHighlight text={segment.displayText}
                  matches={searchMatches.get(segment.id)} active={activeMatch} /></span></button>
            </Fragment>
          ))}
        </p>}
      </div>
    </div>
  );
}
