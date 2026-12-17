import { describe, it, expect } from 'vitest';
import { render, screen } from '@testing-library/svelte';
import { createRawSnippet } from 'svelte';
import TunnelSection from './TunnelSection.svelte';

const snip = (text: string) => createRawSnippet(() => ({ render: () => `<span>${text}</span>` }));

describe('TunnelSection', () => {
	it('count=0: рисует empty вместо children', () => {
		render(TunnelSection, { props: { title: 'AWG', count: 0, children: snip('тело'), empty: snip('пусто') } });
		expect(screen.getByText('пусто')).toBeTruthy();
		expect(screen.queryByText('тело')).toBeNull();
	});

	it('заголовок читается с числом через пробел', () => {
		render(TunnelSection, { props: { title: 'AWG', count: 2, children: snip('тело') } });
		expect(screen.getByRole('heading', { level: 2 }).textContent).toBe('AWG 2');
	});

	it('count>0: рисует children и заголовок', () => {
		render(TunnelSection, { props: { title: 'AWG', count: 2, children: snip('тело'), empty: snip('пусто') } });
		expect(screen.getByText('тело')).toBeTruthy();
		expect(screen.queryByText('пусто')).toBeNull();
		expect(screen.getByRole('heading', { name: /AWG/ })).toBeTruthy();
	});
});
