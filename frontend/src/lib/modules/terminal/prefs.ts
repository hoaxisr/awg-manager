const FONT_SIZE = 'awgm.terminal.fontSize';
const FONT_DEFAULT = 14;

type Kind = 'login' | 'password';
type Store = Pick<Storage, 'getItem' | 'setItem' | 'removeItem'>;

const SECRETS: Record<Kind, string> = {
	login: 'awgm.terminal.login',
	password: 'awgm.terminal.password',
};

export function loadFontSize(s: Pick<Storage, 'getItem'>): number {
	const n = Number(s.getItem(FONT_SIZE));
	return Number.isInteger(n) && n >= 10 && n <= 24 ? n : FONT_DEFAULT;
}

export function saveFontSize(s: Pick<Storage, 'setItem'>, n: number): void {
	s.setItem(FONT_SIZE, String(n));
}

/**
 * Логин или пароль оболочки (B34): в первый раз спрашивает `ask`, дальше — из `s`, это
 * `sessionStorage` вкладки. `null` — пользователь отказался.
 */
export async function secret(kind: Kind, s: Store, ask: (kind: Kind) => Promise<string | null>): Promise<string | null> {
	const saved = s.getItem(SECRETS[kind]);
	if (saved !== null) return saved;
	const value = await ask(kind);
	if (value !== null) s.setItem(SECRETS[kind], value);
	return value;
}

export function hasSecrets(s: Store): boolean {
	return Object.values(SECRETS).some((key) => s.getItem(key) !== null);
}

export function forgetSecrets(s: Store): void {
	for (const key of Object.values(SECRETS)) s.removeItem(key);
}
