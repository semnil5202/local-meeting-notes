import { useEffect, useId, useRef, useState } from 'react';
import Icon from './Icon';

const maxSpeakerCount = 100;
const modes = [[false, '자동 감지', 'sparkles'], [true, '직접 지정', 'sliders']] as const;

export default function SpeakerCountDropdown({ count, hasManualChanges, onSave, onClose }: {
  count: number | null;
  hasManualChanges: boolean;
  onSave: (count: number | null, replaceManual: boolean) => Promise<void>;
  onClose: (restoreFocus?: boolean) => void;
}) {
  const panel = useRef<HTMLFormElement>(null);
  const initialChoice = useRef<HTMLInputElement>(null);
  const headingId = useId();
  const modeName = useId();
  const errorId = useId();
  const [fixed, setFixed] = useState(count !== null);
  const [value, setValue] = useState(count == null ? '' : String(count));
  const [confirming, setConfirming] = useState(false);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState('');
  const next = fixed ? Number(value) : null;
  const invalid = next !== null && (!Number.isInteger(next) || next < 1 || next > maxSpeakerCount);

  useEffect(() => { initialChoice.current?.focus({ preventScroll: true }); }, []);

  useEffect(() => {
    function dismiss(event: PointerEvent) {
      const target = event.target as Element;
      if (!saving && !panel.current?.contains(target) && !target.closest('[aria-controls="speaker-count-dropdown"]')) {
        onClose(false);
      }
    }
    document.addEventListener('pointerdown', dismiss);
    return () => document.removeEventListener('pointerdown', dismiss);
  }, [onClose, saving]);

  async function save() {
    if (saving || invalid || next === count) return;
    if (hasManualChanges && !confirming) {
      setConfirming(true);
      return;
    }
    setSaving(true);
    setError('');
    try {
      await onSave(next, confirming);
      onClose();
    } catch (reason) {
      setError(reason instanceof Error ? reason.message : String(reason));
    } finally {
      setSaving(false);
    }
  }

  function updateValue(value: string) {
    setValue(value);
    setConfirming(false);
    setError('');
  }

  function step(delta: number) {
    const current = Number(value) || 0;
    updateValue(String(Math.min(maxSpeakerCount, Math.max(1, Math.trunc(current) + delta))));
  }

  return <form ref={panel} id="speaker-count-dropdown" className="speaker-count-dropdown" role="dialog"
    aria-labelledby={headingId} onSubmit={(event) => { event.preventDefault(); void save(); }}
    onKeyDown={(event) => { if (event.key === 'Escape' && !saving) { event.stopPropagation(); onClose(); } }}>
    <div className="speaker-change-heading">
      <h2 id={headingId}>참여자 수</h2>
      <button type="button" className="speaker-dismiss" aria-label="닫기" disabled={saving} onClick={() => onClose()}>
        <Icon name="close" />
      </button>
    </div>
    <fieldset className="speaker-count-modes" disabled={saving}>
      <legend className="sr-only">참여자 수 설정 방식</legend>
      {modes.map(([isFixed, label, icon]) => (
        <label className="speaker-option speaker-count-mode" key={label} data-active={fixed === isFixed || undefined}>
          <input className="sr-only" type="radio" name={modeName} checked={fixed === isFixed}
            ref={(count !== null) === isFixed ? initialChoice : undefined}
            onChange={() => { setFixed(isFixed); setConfirming(false); setError(''); }} />
          <span className="speaker-count-mode-icon"><Icon name={icon} /></span>
          <span>{label}</span>
          {fixed === isFixed && <Icon name="check" />}
        </label>
      ))}
    </fieldset>
    {fixed && <div className="speaker-count-stepper" role="group" aria-label="참여자 수 조절">
      <button type="button" aria-label="참여자 1명 줄이기" disabled={saving || Number(value) <= 1}
        onClick={() => step(-1)}>−</button>
      <label className="speaker-count-value">
        <input aria-label="직접 지정할 참여자 수" type="number" min="1" max={maxSpeakerCount} step="1" inputMode="numeric"
          value={value} placeholder="–" disabled={saving} aria-invalid={value !== '' && invalid || undefined}
          aria-describedby={value !== '' && invalid ? errorId : undefined}
          onChange={(event) => updateValue(event.target.value)} />
        <span aria-hidden="true">명</span>
      </label>
      <button type="button" aria-label="참여자 1명 늘리기" disabled={saving || Number(value) >= maxSpeakerCount}
        onClick={() => step(1)}><Icon name="plus" /></button>
    </div>}
    {fixed && value !== '' && invalid && <p id={errorId} className="field-error">1명에서 {maxSpeakerCount}명 사이로 입력해 주세요.</p>}
    {confirming && <p className="speaker-count-warning" role="status">재분리가 완료되면 수동으로 수정한 참여자 이름과 발언 배정이 새 결과로 교체됩니다.</p>}
    {error && <p className="field-error" role="alert">{error}</p>}
    <div className="speaker-count-actions">
      <button type="submit" className="button button-primary" disabled={saving || invalid || next === count}>
        {saving ? '저장 중…' : confirming ? '재분리' : '저장'}
      </button>
    </div>
  </form>;
}
