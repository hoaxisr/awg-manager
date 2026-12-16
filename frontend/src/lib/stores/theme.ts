import { browser } from '$app/environment';
import { writable } from 'svelte/store';

// Один вид — стиль Keenetic (палитра ndw-ui-kit в lib/styles/ndw-tokens.css).
// Стор хранит только выбор режима; цвета живут в CSS под data-theme.

export type ThemeMode = 'light' | 'dark';
export type ThemeModePreference = 'system' | ThemeMode;

export interface ThemeState {
	preference: ThemeModePreference;
	mode: ThemeMode;
}

const storageKey = 'awg-manager-theme';
const SYSTEM_LIGHT_MEDIA_QUERY = '(prefers-color-scheme: light)';

/** Цвет полосы браузера = фон шапки (ndw-ui-kit `--ndwu-color-gray-0` светлой/тёмной). */
const THEME_COLOR: Record<ThemeMode, string> = { light: '#ffffff', dark: '#1e2533' };

function isPreference(value: unknown): value is ThemeModePreference {
	return value === 'system' || value === 'light' || value === 'dark';
}

/** Читает выбор из хранилища; понимает форматы 2.x (JSON с preset/modePreference/legacyMode). */
function readStoredPreference(): ThemeModePreference {
	const stored = localStorage.getItem(storageKey);
	if (!stored) return 'system';
	if (isPreference(stored)) return stored;
	try {
		const parsed = JSON.parse(stored) as { modePreference?: unknown; legacyMode?: unknown } | null;
		if (isPreference(parsed?.modePreference)) return parsed.modePreference;
		if (parsed?.legacyMode === 'light' || parsed?.legacyMode === 'dark') return parsed.legacyMode;
	} catch {
		// мусор в хранилище — режим по умолчанию
	}
	return 'system';
}

function systemMode(): ThemeMode {
	return window.matchMedia(SYSTEM_LIGHT_MEDIA_QUERY).matches ? 'light' : 'dark';
}

function setMeta(name: string, content: string): void {
	let meta = document.querySelector<HTMLMetaElement>(`meta[name="${name}"]`);
	if (!meta) {
		meta = document.createElement('meta');
		meta.setAttribute('name', name);
		document.head.appendChild(meta);
	}
	meta.setAttribute('content', content);
}

function apply(mode: ThemeMode): void {
	const root = document.documentElement;
	root.setAttribute('data-theme', mode);
	root.style.colorScheme = mode;
	setMeta('theme-color', THEME_COLOR[mode]);
	setMeta('apple-mobile-web-app-status-bar-style', mode === 'light' ? 'default' : 'black');
}

/** Значения CSS-переменных активной темы (для xterm, которому нужны цвета строкой). */
export function readThemeTokens(keys: string[]): Record<string, string> {
	const style = getComputedStyle(document.documentElement);
	const out: Record<string, string> = {};
	for (const key of keys) {
		const value = style.getPropertyValue(key).trim();
		if (value) out[key] = value; // пустое не отдаём — у потребителя сработает запасной цвет
	}
	return out;
}

function createThemeStore() {
	const { subscribe, set } = writable<ThemeState>({ preference: 'system', mode: 'dark' });
	let preference: ThemeModePreference = 'system';
	let listening = false;

	function commit(next: ThemeModePreference): void {
		preference = next;
		const mode = next === 'system' ? systemMode() : next;
		localStorage.setItem(storageKey, next);
		apply(mode);
		set({ preference: next, mode });
	}

	return {
		subscribe,
		init: () => {
			if (!browser) return;
			if (!listening) {
				listening = true;
				window.matchMedia(SYSTEM_LIGHT_MEDIA_QUERY).addEventListener('change', () => {
					if (preference === 'system') commit('system');
				});
			}
			commit(readStoredPreference());
		},
		setMode: (next: ThemeModePreference) => commit(next),
	};
}

export const theme = createThemeStore();
