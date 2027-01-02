// Готовые бандлы компонентов (build-modules/<имя>/ui) под настоящим ctx панели: страница каждого адреса встаёт,
// консоль чиста, язык меняется, снятие ничего не оставляет. Ответов ядра нет — или оно молчит, или отказывает.
import '$lib/test-utils/dom';
import { existsSync, readdirSync, readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { FEEDS } from '$lib/components/overview/ProxiesFeed.svelte';
import { mountThirdParty, type Mounted, type Problem } from '$lib/shell/thirdParty';
import { flush } from '$lib/test-utils/flush';
import { pathIn } from '$lib/utils/pathIn';

vi.mock('$app/navigation', () => ({ goto: vi.fn(async () => {}) }));

const ROOT = resolve('build-modules');
const names = readdirSync(ROOT).filter((name) => existsSync(`src/lib/modules/${name}/entry.ts`));
const entry = (name: string) => `${ROOT}/${name}/ui/index.js`;

const silent = () => new Promise<Response>(() => {});
const refusing = async () => new Response(JSON.stringify({ code: 'not_found', message: 'm' }), { status: 404 });

const loud = vi.fn();
let mounted: Mounted | undefined;
let styles: MutationObserver;

type Bundle = Parameters<typeof mountThirdParty>[1];

/** Поднять бандл и дождаться, пока `shown` станет не нулём. */
async function up(what: Pick<Bundle, 'name' | 'base' | 'url' | 'pick'>, shown: (target: Element) => number) {
	const target = document.body.appendChild(document.createElement('div'));
	const failed: Problem[] = [];
	mounted = mountThirdParty(target, {
		...what,
		entry: entry(what.name),
		locale: 'ru',
		title: () => 'X',
		onfail: (problem) => failed.push(problem),
		onheader: () => {},
		onunsaved: () => {},
		onask: async () => false,
	});
	await vi.waitFor(() => expect(failed.length + shown(target)).toBeGreaterThan(0), 20_000);
	expect(failed).toEqual([]);
	return mounted;
}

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
	const base = (address: string) => routes.find((r) => pathIn(r, address) !== undefined) ?? '';

	it('адреса страниц — внутри ui.routes манифеста, и у каждого из них страница есть', () => {
		expect(addresses.filter((a) => base(a) === '')).toEqual([]);
		expect(routes.filter((r) => !addresses.includes(r))).toEqual([]);
		expect(routes).not.toEqual([]);
	});

	// Вход `overview` — у тех, кого называет «Обзор»: без него карточки движка молча не будет.
	it.runIf(FEEDS.includes(name))('overview встаёт и снимается', async () => {
		vi.stubGlobal('fetch', vi.fn(silent));
		const report = vi.fn();
		const pick: Bundle['pick'] = ({ overview }) => (el: HTMLElement, ctx: unknown) => (overview as (...a: unknown[]) => unknown)(el, ctx, report);
		const page = await up({ name, base: '', url: new URL('/', location.origin), pick }, () => report.mock.calls.length);
		page.unmount();
		await flush();
		expect(loud.mock.calls).toEqual([]);
	}, 30_000);

	describe.each(addresses)('%s', (address) => {
		it.each([['ядро молчит', silent], ['ядро отказывает', refusing]])('%s', async (_, answer) => {
			vi.stubGlobal('fetch', vi.fn(answer));
			const page = await up({ name, base: base(address), url: new URL(address, location.origin) }, (target) => target.childElementCount);
			await flush();
			expect(page.translated('en')).toBe(true);
			await flush();
			expect(document.body.textContent).not.toMatch(/[А-Яа-я]/);
			page.unmount();
			await flush();
			expect(document.body.innerHTML).toBe('<div></div>');
			expect(loud.mock.calls).toEqual([]);
		}, 30_000);
	});
});

