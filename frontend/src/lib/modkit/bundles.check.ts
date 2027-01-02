// Готовые бандлы компонентов (build-modules/<имя>/ui) под настоящим ctx панели: страница каждого адреса встаёт,
// консоль чиста, язык меняется, снятие ничего не оставляет. Ответов ядра нет — или оно молчит, или отказывает.
import '$lib/test-utils/dom';
import { existsSync, readdirSync, readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { FEEDS } from '$lib/components/overview/ProxiesFeed.svelte';
import { mountThirdParty, type Mounted, type Problem } from '$lib/shell/thirdParty';
import { flush } from '$lib/test-utils/flush';

vi.mock('$app/navigation', () => ({ goto: vi.fn(async () => {}) }));

const ROOT = resolve('build-modules');
const names = readdirSync(ROOT).filter((name) => existsSync(`src/lib/modules/${name}/entry.ts`));
const entry = (name: string) => `${ROOT}/${name}/ui/index.js`;

const silent = () => new Promise<Response>(() => {});
const refusing = async () => new Response(JSON.stringify({ code: 'not_found', message: 'm' }), { status: 404 });

const loud = vi.fn();
let mounted: Mounted | undefined;
let styles: MutationObserver;

beforeEach(() => {
	// Потоки страниц (`api.sse`) и шрифт терминала: jsdom ни `EventSource`, ни `document.fonts` не знает.
	Object.defineProperty(document, 'fonts', { configurable: true, value: { load: async () => [] } });
	vi.stubGlobal('EventSource', class extends EventTarget { close() {} });
	for (const kind of ['error', 'warn'] as const) vi.spyOn(console, kind).mockImplementation(loud);
	process.on('unhandledRejection', loud);
	// jsdom стили не грузит; наше дело — что бандл просит файл, который есть.
	styles = new MutationObserver((records) => {
		for (const node of records.flatMap((r) => [...r.addedNodes]))
			if (node instanceof HTMLLinkElement) node.dispatchEvent(new Event(existsSync(new URL(node.href)) ? 'load' : 'error'));
	});
	styles.observe(document.head, { childList: true });
});

afterEach(() => {
	mounted?.unmount();
	styles.disconnect();
	process.off('unhandledRejection', loud);
	loud.mockReset();
	document.body.replaceChildren();
	vi.restoreAllMocks();
	vi.unstubAllGlobals();
});

it('есть что проверять', () => expect(names).not.toEqual([]));

describe.each(names)('%s', (name) => {
	const source = readFileSync(`src/lib/modules/${name}/entry.ts`, 'utf8');
	const addresses = [...source.matchAll(/^\t?.*'(\/[^']*)': \(\) => import\(/gm)].map(([, id]) => id.replace(/\[[^\]]+\]/g, 'x'));
	const { routes }: { routes: string[] } = JSON.parse(readFileSync(`../rust/crates/awgm-mod-${name}/manifest.json`, 'utf8')).ui;
	const base = (address: string) => routes.find((r) => address === r || address.startsWith(`${r}/`)) ?? '';

	it('адреса страниц — внутри ui.routes манифеста', () => {
		expect(addresses).not.toEqual([]);
		expect(addresses.filter((a) => base(a) === '')).toEqual([]);
	});

	// Вход `overview` — у тех, кого называет «Обзор»: без него карточки движка молча не будет.
	it.runIf(FEEDS.includes(name))('overview встаёт и снимается', async () => {
		vi.stubGlobal('fetch', vi.fn(silent));
		const target = document.body.appendChild(document.createElement('div'));
		const report = vi.fn();
		const failed: Problem[] = [];
		mounted = mountThirdParty(target, {
			name,
			base: '',
			entry: entry(name),
			pick: ({ overview }) => (el: HTMLElement, ctx: unknown) => (overview as (...a: unknown[]) => unknown)(el, ctx, report),
			locale: 'ru',
			title: () => '',
			url: new URL('/', location.origin),
			onfail: (problem) => failed.push(problem),
			onheader: () => {},
			onunsaved: () => {},
			onask: async () => false,
		});
		await vi.waitFor(() => expect(failed.length + report.mock.calls.length).toBeGreaterThan(0), 20_000);
		expect(failed).toEqual([]);
		mounted.unmount();
		await flush();
		expect(loud.mock.calls).toEqual([]);
	}, 30_000);

	describe.each(addresses)('%s', (address) => {
		it.each([['ядро молчит', silent], ['ядро отказывает', refusing]])('%s', async (_, answer) => {
			vi.stubGlobal('fetch', vi.fn(answer));
			const target = document.body.appendChild(document.createElement('div'));
			const failed: Problem[] = [];
			mounted = mountThirdParty(target, {
				name,
				base: base(address),
				entry: entry(name),
				locale: 'ru',
				title: () => 'X',
				url: new URL(address, location.origin),
				onfail: (problem) => failed.push(problem),
				onheader: () => {},
				onunsaved: () => {},
				onask: async () => false,
			});
			await vi.waitFor(() => expect(failed.length + target.childElementCount).toBeGreaterThan(0), 20_000);
			expect(failed).toEqual([]);
			await flush();
			expect(mounted.translated('en')).toBe(true);
			await flush();
			expect(document.body.textContent).not.toMatch(/[А-Яа-я]/);
			mounted.unmount();
			await flush();
			expect(document.body.innerHTML).toBe('<div></div>');
			expect(loud.mock.calls).toEqual([]);
		}, 30_000);
	});
});

