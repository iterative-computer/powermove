export const clock = (seconds: number) => {
  const s = Math.max(0, Math.floor(seconds + 0.001)), two = (n: number) => String(n).padStart(2, '0');
  return s < 3600 ? `${Math.floor(s / 60)}:${two(s % 60)}` : `${Math.floor(s / 3600)}:${two(Math.floor(s / 60) % 60)}:${two(s % 60)}`;
};
const days = (at: Date) => Math.round((new Date().setHours(0, 0, 0, 0) - new Date(at).setHours(0, 0, 0, 0)) / 86_400_000);
/** "today", "yesterday", "Monday", "3 December". */
export const day = (iso: string) => {
  const at = new Date(iso), ago = days(at);
  if (ago <= 0) return 'today';
  if (ago === 1) return 'yesterday';
  if (ago < 7) return at.toLocaleDateString('en', { weekday: 'long' });
  return at.toLocaleDateString('en-GB', { day: 'numeric', month: 'long', ...(at.getFullYear() !== new Date().getFullYear() && { year: 'numeric' }) });
};
