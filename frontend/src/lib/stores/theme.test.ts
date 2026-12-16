import { beforeEach, describe, expect, it, vi } from 'vitest';

type MediaQueryEntry = {
	mql: MediaQueryList;
	handlers: Set<(event: MediaQueryListEvent) => void>;
};

let prefersLight = false;
let mediaQueries: MediaQueryEntry[] = [];

function createLocalStorageMock(): Storage {
	const data = new Map<string, string>();
	return {
		get length() {
			return data.size;
		},
		clear: () => {
			data.clear();
		},
		getItem: (key: string) => data.get(key) ?? null,
		key: (index: number) => Array.from(data.keys())[index] ?? null,
		removeItem: (key: string) => {
			data.delete(key);
		},
		setItem: (key: string, value: string) => {
			data.set(key, value);
		},
	};
}

function installMatchMediaMock(initialPrefersLight: boolean): void {
	prefersLight = initialPrefersLight;
	mediaQueries = [];

	Object.defineProperty(window, 'matchMedia', {
		writable: true,
		configurable: true,
		value: vi.fn((query: string) => {
			const handlers = new Set<(event: MediaQueryListEvent) => void>();
			const mql = {
				matches: prefersLight,
				media: query,
				onchange: null,
				addEventListener: (_type: string, listener: (event: MediaQueryListEvent) => void) => {
					handlers.add(listener);
				},
				removeEventListener: (_type: string, listener: (event: MediaQueryListEvent) => void) => {
					handlers.delete(listener);
				},
				addListener: (listener: (event: MediaQueryListEvent) => void) => {
					handlers.add(listener);
				},
				removeListener: (listener: (event: MediaQueryListEvent) => void) => {
					handlers.delete(listener);
				},
				dispatchEvent: () => true,
			} as MediaQueryList;

			mediaQueries.push({ mql, handlers });
			return mql;
		}),
	});
}

function emitSystemPreference(prefersLightNow: boolean): void {
	prefersLight = prefersLightNow;
	for (const { mql, handlers } of mediaQueries) {
		(mql as { matches: boolean }).matches = prefersLightNow;
		const event = { matches: prefersLightNow, media: mql.media } as MediaQueryListEvent;
		for (const handler of handlers) {
			handler(event);
		}
	}
}

async function initThemeStore() {
	vi.resetModules();
	const module = await import('./theme');
	module.theme.init();
	return module;
}

function latestState(spy: ReturnType<typeof vi.fn>) {
	const current = spy.mock.calls.at(-1)?.[0] as { preference: string; mode: string } | undefined;
	if (!current) throw new Error('Theme state is missing');
	return current;
}

describe('theme store', () => {
	beforeEach(() => {
		vi.stubGlobal('localStorage', createLocalStorageMock());
		installMatchMediaMock(false);
		document.documentElement.removeAttribute('data-theme');
		document.documentElement.removeAttribute('style');
		document.head.innerHTML = `
			<meta name="theme-color" content="#000000" />
			<meta name="apple-mobile-web-app-status-bar-style" content="black" />
		`;
	});

	it('по умолчанию system и режим по prefers-color-scheme', async () => {
		installMatchMediaMock(true);
		const { theme } = await initThemeStore();
		const spy = vi.fn();
		theme.subscribe(spy);
		expect(latestState(spy)).toEqual({ preference: 'system', mode: 'light' });
		expect(document.documentElement.dataset.theme).toBe('light');
	});

	it('переносит режим из хранилища 2.x', async () => {
		const cases: [string, string][] = [
			['{"preset":"neo","modePreference":"dark","custom":{}}', 'dark'],
			['{"preset":"custom","legacyMode":"light"}', 'light'],
			['light', 'light'],
			['{не json', 'system'],
			['{"preset":"mint","modePreference":"purple"}', 'system'],
		];
		for (const [stored, expected] of cases) {
			localStorage.setItem('awg-manager-theme', stored);
			const { theme } = await initThemeStore();
			const spy = vi.fn();
			theme.subscribe(spy);
			expect(latestState(spy).preference, stored).toBe(expected);
			expect(localStorage.getItem('awg-manager-theme'), stored).toBe(expected);
		}
	});

	it('setMode пишет хранилище и data-theme, ставит color-scheme и meta theme-color', async () => {
		const { theme } = await initThemeStore();
		theme.setMode('dark');
		expect(localStorage.getItem('awg-manager-theme')).toBe('dark');
		expect(document.documentElement.dataset.theme).toBe('dark');
		expect(document.documentElement.style.colorScheme).toBe('dark');
		expect(document.querySelector('meta[name="theme-color"]')?.getAttribute('content')).toBe('#1e2533');
		theme.setMode('light');
		expect(document.documentElement.dataset.theme).toBe('light');
		expect(document.documentElement.style.colorScheme).toBe('light');
		expect(document.querySelector('meta[name="theme-color"]')?.getAttribute('content')).toBe('#ffffff');
		expect(
			document.querySelector('meta[name="apple-mobile-web-app-status-bar-style"]')?.getAttribute('content'),
		).toBe('default');
	});

	it('system следует за сменой системной темы, явный режим — нет', async () => {
		const { theme } = await initThemeStore();
		const spy = vi.fn();
		theme.subscribe(spy);
		expect(latestState(spy).mode).toBe('dark');
		emitSystemPreference(true);
		expect(latestState(spy).mode).toBe('light');
		theme.setMode('dark');
		emitSystemPreference(false);
		emitSystemPreference(true);
		expect(latestState(spy)).toEqual({ preference: 'dark', mode: 'dark' });
	});

	it('не ставит инлайн-переменные --color-* на html', async () => {
		await initThemeStore();
		expect(document.documentElement.style.getPropertyValue('--color-accent')).toBe('');
		expect(document.documentElement.style.getPropertyValue('--color-bg-primary')).toBe('');
	});
});
