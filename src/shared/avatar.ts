const AVATAR_COLORS = [
  "#1a73e8",
  "#e8710a",
  "#188038",
  "#d93025",
  "#9334e6",
  "#007b83",
  "#b06000",
  "#5f6368",
  "#d01884",
];

export function avatarColor(seed: string): string {
  let h = 0;
  for (let i = 0; i < seed.length; i++) h = (h * 31 + seed.charCodeAt(i)) >>> 0;
  return AVATAR_COLORS[h % AVATAR_COLORS.length];
}

export function initials(name: string): string {
  const first = Array.from(name.trim())[0];
  return first ? first.toUpperCase() : "?";
}
