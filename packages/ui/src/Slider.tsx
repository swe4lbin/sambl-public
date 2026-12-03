import type { CSSProperties, KeyboardEvent } from 'react';
import { CUSTOM_LABEL, consequenceOf, noteOf, type SliderDef, type SliderPosition } from './slider-model';

/**
 * One plan slider: a native range input over the slider's stops, the stop
 * names under it (clickable; clicking the current stop of a Custom slider
 * snaps it back), and the consequence of the position below. Arrow keys move
 * between stops; aria-valuetext names the stop, or Custom.
 *
 * `thumb` places the thumb while the position is Custom (the last stop it
 * was on); `onChange` gets the stop index the user picked.
 */
export function Slider({ def, position, thumb, id, disabled, onChange }: {
  def: SliderDef;
  position: SliderPosition;
  thumb: number;
  id: string;
  disabled?: boolean;
  onChange: (stop: number) => void;
}) {
  const custom = position === 'custom';
  const value = custom ? thumb : position;
  const last = def.stops.length - 1;
  const labelId = `${id}-label`;
  const note = noteOf(def.id, position);
  // Arrows step one stop (from a Custom position too), Home and End go to the ends.
  const onKeyDown = (event: KeyboardEvent<HTMLInputElement>) => {
    const next = {
      ArrowLeft: value - 1, ArrowDown: value - 1, ArrowRight: value + 1, ArrowUp: value + 1, Home: 0, End: last,
    }[event.key];
    if (next === undefined) return;
    event.preventDefault();
    const stop = Math.max(0, Math.min(last, next));
    if (stop !== value || custom) onChange(stop);
  };
  return (
    <div className={'pd-row' + (custom ? ' custom' : '')} data-slider={def.id}>
      <span className="pd-row-label" id={labelId}>{def.label}</span>
      <div className="pd-track">
        <input
          id={id}
          type="range"
          className="pd-range"
          min={0}
          max={last}
          step={1}
          value={value}
          disabled={disabled}
          style={{ '--pct': `${(value / last) * 100}%` } as CSSProperties}
          aria-labelledby={labelId}
          aria-describedby={`${id}-line`}
          aria-valuetext={custom ? CUSTOM_LABEL : def.stops[value].label}
          onKeyDown={onKeyDown}
          onChange={(event) => onChange(Number(event.target.value))}
        />
        {def.stops.map((stop, index) => (
          <button
            key={stop.name}
            type="button"
            className={'pd-tick' + (index === value ? ' on' : '')}
            style={{ '--i': index, '--n': def.stops.length } as CSSProperties}
            tabIndex={-1}
            disabled={disabled}
            data-stop={stop.name}
            onClick={() => onChange(index)}
          >{stop.label}</button>
        ))}
      </div>
      <p className="pd-line" id={`${id}-line`}>
        {custom && <span className="pd-custom">{CUSTOM_LABEL}</span>}
        {consequenceOf(def.id, position)}
        {note && <span className="pd-note">{note}</span>}
      </p>
    </div>
  );
}
