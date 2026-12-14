// Tuned for dark ink surfaces; deliberately avoids the lime signal accent.
const AVATAR_COLORS = [
  "#7b6cf0",
  "#f0786c",
  "#3fae9f",
  "#d99a2b",
  "#5b93ee",
  "#cf62a8",
  "#8a9a5b",
  "#c27c52",
  "#6f7f99",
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
