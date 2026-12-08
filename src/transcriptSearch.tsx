import { Fragment } from 'react';

type SearchSegment = { id: number; text: string };
export type MatchPart = { index: number; start: number; end: number };

export function findTranscriptMatches(groups: SearchSegment[][], query: string) {
  const bySegment = new Map<number, MatchPart[]>();
  const term = query.trim();
  let count = 0;
  if (!term) return { bySegment, count };

  const escaped = term.split(/\s+/u).map((word) => word.replace(/[.*+?^$(){}|[\]\\]/g, '\\$&'));
  const pattern = new RegExp(escaped.join('\\s+'), 'giu');

  for (const group of groups) {
    const paragraph = group.map((segment) => segment.text).join(' ');
    const matches = Array.from(paragraph.matchAll(pattern), (match) => ({
      index: count++, start: match.index, end: match.index + match[0].length,
    }));
    if (!matches.length) continue;

    // A result can span two rendered segments without changing either seek target.
    let first = 0;
    let offset = 0;
    for (const segment of group) {
      const end = offset + segment.text.length;
      while (first < matches.length && matches[first].end <= offset) first++;
      const parts: MatchPart[] = [];
      for (let i = first; i < matches.length && matches[i].start < end; i++) {
        const match = matches[i];
        const start = Math.max(match.start, offset);
        const stop = Math.min(match.end, end);
        if (start < stop) parts.push({ index: match.index, start: start - offset, end: stop - offset });
      }
      if (parts.length) bySegment.set(segment.id, parts);
      offset = end + 1;
    }
  }
  return { bySegment, count };
}

export function TranscriptHighlight({ text, matches, active }: {
  text: string;
  matches?: MatchPart[];
  active?: number;
}) {
  if (!matches?.length) return text;

  return <>
    {matches.map((match, index) => (
      <Fragment key={match.start}>
        {text.slice(index === 0 ? 0 : matches[index - 1].end, match.start)}
        <mark data-transcript-match={match.index} data-active-match={active === match.index || undefined}>
          {text.slice(match.start, match.end)}
        </mark>
      </Fragment>
    ))}
    {text.slice(matches[matches.length - 1].end)}
  </>;
}
