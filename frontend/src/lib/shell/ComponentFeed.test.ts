// Вход `overview` бандла: зовётся со своим ctx и report, снимается вместе с карточкой.
import '$lib/test-utils/dom';
import { render } from '@testing-library/svelte';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import type { ModuleRow } from '$lib/api/coreModules';
import ProxiesFeed, { FEEDS } from '$lib/components/overview/ProxiesFeed.svelte';
import { locale } from '$lib/i18n';
import { modules } from '$lib/stores/modules';
import { flush } from '$lib/test-utils/flush';

vi.mock('$app/navigation', () => ({ goto: vi.fn() }));
vi.mock('$app/state', () => ({ page: { url: new URL('http://router/') } }));
const stop = vi.fn();
const overview = vi.fn();
vi.mock('/_x/foo/1/index.js', () => ({ overview }));
vi.mock('/_x/foo/none/index.js', () => ({ overview: undefined }));

const row = (entry: string) => ({ name: 'foo', title: { ru: 'F', en: 'F' }, entry }) as unknown as ModuleRow;

beforeEach(() => {
	vi.spyOn(console, 'error').mockImplementation(() => {});
	FEEDS.foo = 'bundle';
	overview.mockReset().mockReturnValue(stop);
	stop.mockReset();
});
afterEach(() => {
	delete FEEDS.foo;
	locale.set('ru');
	vi.restoreAllMocks();
});

it('report доходит до карточки; язык меняется на месте; снятие снимает', async () => {
	modules.applyMutationResponse([row('/_x/foo/1/index.js')]);
	const report = vi.fn();
	const { unmount } = render(ProxiesFeed, { name: 'foo', report });
	await vi.waitFor(() => expect(overview).toHaveBeenCalledTimes(1));
	const [, ctx, give] = overview.mock.calls[0];
	const onLocale = vi.fn();
	ctx.onLocale(onLocale);
	give('view');
	expect(report).toHaveBeenCalledExactlyOnceWith('view');
	locale.set('en');
	await flush();
	expect(onLocale).toHaveBeenCalledExactlyOnceWith('en');
	unmount();
	expect(stop).toHaveBeenCalledTimes(1);
	expect(report).toHaveBeenLastCalledWith(null);
});

it('входа нет — карточки нет, причина в консоли', async () => {
	modules.applyMutationResponse([row('/_x/foo/none/index.js')]);
	const { container } = render(ProxiesFeed, { name: 'foo', report: vi.fn() });
	await vi.waitFor(() => expect(console.error).toHaveBeenCalledWith(expect.stringContaining('foo: page did not open (export)'), undefined));
	expect(container.textContent).toBe('');
});
