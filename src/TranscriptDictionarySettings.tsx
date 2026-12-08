import { invoke } from '@tauri-apps/api/core';
import { useEffect, useRef, useState } from 'react';
import ChoiceControl from './ChoiceControl';

type Rule = { aliases: string[]; replacement: string };
type Dictionary = { maxDistance: number; rules: Rule[] };
type DraftRule = { id: number; aliases: string; replacement: string };

function revealSaveError(message: HTMLParagraphElement | null) {
  message?.scrollIntoView({ block: 'nearest' });
}

export default function TranscriptDictionarySettings() {
  const nextId = useRef(1);
  const [saved, setSaved] = useState<Dictionary | null>(null);
  const [rules, setRules] = useState<DraftRule[]>([]);
  const [fuzzy, setFuzzy] = useState(false);
  const [distance, setDistance] = useState('1');
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState('');

  useEffect(() => {
    let active = true;
    void invoke<Dictionary>('get_transcript_dictionary').then((dictionary) => {
      if (!active) return;
      setSaved(dictionary);
      setFuzzy(dictionary.maxDistance > 0);
      setDistance(String(dictionary.maxDistance || 1));
      const rows = dictionary.rules.map((rule) => ({
        id: nextId.current++,
        aliases: rule.aliases.join(', '),
        replacement: rule.replacement,
      }));
      setRules(rows.length ? rows : [{ id: nextId.current++, aliases: '', replacement: '' }]);
    }).catch(() => {
      if (active) setError('전사 단어사전을 불러오지 못했습니다.');
    });
    return () => { active = false; };
  }, []);

  const dictionary: Dictionary = {
    maxDistance: fuzzy ? Number(distance) : 0,
    rules: rules.map((rule) => ({
      aliases: [...new Set(rule.aliases.split(/[,，]/u).map((alias) => alias.trim()).filter(Boolean))],
      replacement: rule.replacement.trim(),
    })).filter((rule) => rule.aliases.length > 0 || rule.replacement),
  };
  const validDistance = !fuzzy || /^[1-9]$/.test(distance);
  const changed = JSON.stringify(dictionary) !== JSON.stringify(saved);

  function updateRule(id: number, field: 'aliases' | 'replacement', value: string) {
    setRules((current) => current.map((rule) => rule.id === id ? { ...rule, [field]: value } : rule));
    setError('');
  }

  async function save() {
    setSaving(true);
    setError('');
    try {
      const normalized = await invoke<Dictionary>('set_transcript_dictionary', { dictionary });
      setSaved(normalized);
    } catch (cause) {
      setError(typeof cause === 'string' ? cause : '전사 단어사전을 저장하지 못했습니다.');
    } finally {
      setSaving(false);
    }
  }

  return (
    <form className="settings-section" aria-labelledby="transcript-dictionary-title"
      aria-describedby="transcript-dictionary-help" onSubmit={(event) => {
      event.preventDefault();
      if (saved && changed && validDistance && !saving) void save();
    }}>
      <h2 id="transcript-dictionary-title">전사 단어사전</h2>
      <p id="transcript-dictionary-help">전사문 속 단어를 원하는 단어로 바꿉니다. 교정할 단어가 여러 개면 쉼표(,)로 구분하세요.</p>
      {saved && <>
        <fieldset className="dictionary-modes" disabled={saving}>
          <legend className="sr-only">교정 범위</legend>
          <label className="settings-choice">
            <ChoiceControl type="radio" name="dictionary-mode" checked={!fuzzy}
              onChange={() => { setFuzzy(false); setError(''); }} />
            등록한 단어만 교정
          </label>
          <div className="dictionary-fuzzy">
            <ChoiceControl id="dictionary-fuzzy" type="radio" name="dictionary-mode" checked={fuzzy}
              aria-label="글자 차이도 교정"
              onChange={() => { setFuzzy(true); setError(''); }} />
            <input className="dictionary-distance" type="text" inputMode="numeric" maxLength={1}
              aria-label="허용할 글자 차이 (1~9)" aria-invalid={!validDistance}
              disabled={!fuzzy} value={distance} onFocus={(event) => event.currentTarget.select()}
              onKeyDown={(event) => {
                if (event.metaKey || event.ctrlKey || event.altKey || !/^[1-9]$/.test(event.key)) return;
                event.preventDefault();
                setDistance(event.key);
                setError('');
              }}
              onChange={(event) => {
                setDistance(event.target.value.replace(/[^1-9]/g, ''));
                setError('');
              }} />
            <label htmlFor="dictionary-fuzzy">글자 차이도 교정</label>
          </div>
        </fieldset>
        {rules.length > 0 && <div className="dictionary-rules" role="group" aria-label="교정 규칙">
          <span aria-hidden="true">교정할 단어</span>
          <span aria-hidden="true">바꿔 쓸 단어</span>
          <span />
          {rules.map((rule, index) => (
            <div className="dictionary-rule" key={rule.id}>
              <input type="text" aria-label={`규칙 ${index + 1} 교정할 단어`} value={rule.aliases}
                disabled={saving} onChange={(event) => updateRule(rule.id, 'aliases', event.target.value)} />
              <input type="text" aria-label={`규칙 ${index + 1} 바꿔 쓸 단어`} value={rule.replacement}
                disabled={saving} onChange={(event) => updateRule(rule.id, 'replacement', event.target.value)} />
              <button type="button" className="button button-outline" aria-label={`교정 규칙 ${index + 1} 삭제`}
                disabled={saving} onClick={() => {
                  setRules((current) => current.filter((item) => item.id !== rule.id));
                  setError('');
                }}>삭제</button>
            </div>
          ))}
        </div>}
        <div className="dictionary-actions">
          <button className="button button-outline" type="button" disabled={saving} onClick={() => {
            const id = nextId.current++;
            setRules((current) => [...current, { id, aliases: '', replacement: '' }]);
            setError('');
          }}>+ 교정 규칙 추가</button>
          <div className="dictionary-save-actions">
            <button className="button button-primary" type="submit" disabled={!changed || !validDistance || saving}>
              단어사전 저장
            </button>
            {error && <p ref={revealSaveError} role="alert" className="field-error">{error}</p>}
          </div>
        </div>
      </>}
      {!saved && error && <p role="alert" className="field-error">{error}</p>}
    </form>
  );
}
