import { afterEach, expect, it } from 'vitest';
import { cleanup, render, screen } from '@testing-library/svelte';
import { createRawSnippet } from 'svelte';
import { locale } from '$lib/i18n';
import { rustSource } from '$lib/test-utils/rustSource';
import { STATUSES, row } from './rows.test-helper';
import WarpDetail from './WarpDetail.svelte';
import WarpTable from './WarpTable.svelte';

afterEach(() => {
	cleanup();
	locale.set('ru');
});

const nop = () => {};
const children = createRawSnippet(() => ({ render: () => '<p></p>' }));

it('knows every status of the module', () => {
	const codes = /pub enum Code \{([^]*?)\}/.exec(rustSource('awgm-mod-freevpn/src/tunnel_status.rs'))![1];
	expect(STATUSES).toHaveLength(codes.split(',').length - 1);
});

// Карточка «Обзора» берёт те же слова у модуля: `card_and_page_name_every_status_alike`.
it.each(STATUSES)('$code is told in the words and the colour of the module', ({ code, tone, text }) => {
	const dot = { ok: 'success', warn: 'warning', err: 'error', off: 'muted' }[tone];
	for (const lang of ['ru', 'en'] as const) {
		locale.set(lang);
		const r = row({ status: { code, tone, text }, check: null });
		const props = { row: r, checks: [], switching: false, stopping: false, locale: lang, toggling: false, busy: false, children };
		render(WarpDetail, { props: { ...props, ontoggle: nop, onswitch: nop, onautooff: nop, ontune: nop, onhistory: nop } });
		const badge = screen.getByRole('status');
		expect(badge.textContent!.trim()).toBe(text[lang]);
		expect(badge.querySelector(`.state-${tone}`)).not.toBeNull();
		cleanup();
		render(WarpTable, { props: { rows: [r], checks: {}, locale: lang, toggling: null, busy: false, ontoggle: nop, onopen: nop, onadd: nop } });
		const cell = document.querySelector('td .state')!;
		expect(cell.textContent!.trim()).toBe(text[lang]);
		expect(cell.querySelector(`.variant-${dot}`)).not.toBeNull();
		cleanup();
	}
});
