import { describe, it, expect, afterEach } from 'vitest';
import { render } from '@testing-library/svelte';
import { flushSync } from 'svelte';
import { locale, m } from '$lib/i18n';
import TermsPage from '../../routes/terms/+page.svelte';

afterEach(() => {
	locale.set('ru');
	localStorage.clear();
});

describe('reports i18n', () => {

	it('шаблоны issue: заголовки Markdown на языке интерфейса', () => {
		expect(m.diag_issue_heading_what()).toBe('## Что произошло');
		expect(m.diag_issue_context_page({ path: '/x' })).toBe('- Страница: `/x`');

		locale.set('en');
		expect(m.diag_issue_heading_what()).toBe('## What happened');
		expect(m.diag_issue_context_page({ path: '/x' })).toBe('- Page: `/x`');
	});

	it('terms: страница рендерится на языке интерфейса', () => {
		const { container } = render(TermsPage);
		expect(container.querySelector('h1')?.textContent).toBe('Пользовательское соглашение');
		expect(container.querySelector('.intro')?.textContent).toContain('AWG Manager — независимый open-source инструмент');
		expect(container.querySelectorAll('.intro strong')).toHaveLength(1);
		expect(container.querySelector('.faq-a a')?.getAttribute('href')).toBe('https://aviasales.ru');

		locale.set('en');
		flushSync();
		expect(container.querySelector('h1')?.textContent).toBe('User Agreement');
		expect(container.querySelector('.intro')?.textContent).toContain('is an independent open-source tool');
		expect(container.querySelector('.faq-a a')?.textContent).toBe('aviasales.ru');
		expect(container.textContent).not.toMatch(/[А-Яа-яЁё]/);
	});
});
