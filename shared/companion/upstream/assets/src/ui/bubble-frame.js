// Shared by the SVG dialogue bubbles and the native status window.
export const FRAME_INK = '#20232a'
export const FRAME_SHADOW = 3
export const FRAME_SHADOW_ALPHA = 0.32

export function bubblePath(w, h, corner, tail = null) {
  const top = tail?.up ? tail.height : 0
  const bottom = tail && !tail.up ? h - tail.height : h
  const c = corner
  return [
    'M', c, top,
    ...(tail?.up ? ['H', tail.x, 'V', 0, 'H', tail.x + tail.width, 'V', top] : []),
    'H', w - c, 'V', top + c, 'H', w, 'V', bottom - c, 'H', w - c, 'V', bottom,
    ...(tail && !tail.up ? ['H', tail.x + tail.width, 'V', h, 'H', tail.x, 'V', bottom] : []),
    'H', c, 'V', bottom - c, 'H', 0, 'V', top + c, 'H', c, 'Z',
  ].join(' ')
}
