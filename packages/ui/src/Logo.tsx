/*
 * The Sambl mark, "Segmented S" (docs/mockups/v4/logo.html): the S drawn as the
 * segmented progress bar, four segments, the last one dimmed (pending). It was
 * drawn as a dashed 3.4-wide stroke along
 *   M20 4.7H8.6a3.65 3.65 0 0 0 0 7.3h6.8a3.65 3.65 0 0 1 0 7.3H4
 * (dashes 10.6 1.5 13.4 1.5 13.6, the pending one from 42.1); here the dashes are
 * filled outlines, so every renderer and rasterizer draws the same shape.
 * scripts/make-icons.mjs rasterizes the same geometry for the PWA and desktop icons
 * and index.html carries the small variant as the favicon: change all three together
 * (Logo.test.tsx checks they agree).
 */

/** The three done segments: top bar, left bend into the middle bar, middle bar into the right bend. */
export const LOGO_DONE_PATH =
  'M9.4 3H20v3.4H9.4Z'
  + 'M7.58 3.098A5.35 5.35 0 0 0 8.6 13.7h2.633v-3.4H8.6a1.95 1.95 0 0 1-.372-3.864Z'
  + 'M12.733 10.3H15.4a5.35 5.35 0 0 1 .779 10.643l-.495-3.364a1.95 1.95 0 0 0-.284-3.879h-2.667Z';
/** The pending segment: the bottom bar, drawn at 35% opacity. */
export const LOGO_PENDING_PATH = 'M4 17.6h10.434V21H4Z';

/**
 * The same mark pixel-hinted on a 16-unit grid for 16 and 32 px (the favicon in index.html, the
 * small desktop icons): 2-unit bars on whole pixels, square cuts, one-unit gaps.
 */
export const LOGO_SMALL_DONE_PATH = 'M8 3h5v2H8ZM7 3A3 3 0 0 0 7 9h1V7H7a1 1 0 0 1 0-2ZM9 7h1a3 3 0 0 1 0 6v-2a1 1 0 0 0 0-2H9Z';
export const LOGO_SMALL_PENDING_PATH = 'M4 11h5v2H4Z';

/** The bare mark in currentColor, 24x24. */
export function LogoMark({ className }: { className?: string }) {
  return (
    <svg className={className} viewBox="0 0 24 24" fill="currentColor" aria-hidden="true">
      <path d={LOGO_DONE_PATH} />
      <path d={LOGO_PENDING_PATH} opacity=".35" />
    </svg>
  );
}

/** The app-chrome brand: the mark in a 20 px white chip, then the "sambl" wordmark. */
export function Brand() {
  return (
    <>
      <span className="logo-chip" aria-hidden="true"><LogoMark /></span>
      <b className="wordmark">sambl</b>
    </>
  );
}
