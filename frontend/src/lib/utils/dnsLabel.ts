/** Одна метка DNS в нижнем регистре. */
export const isDnsLabel = (s: string) => /^[a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?$/.test(s);
