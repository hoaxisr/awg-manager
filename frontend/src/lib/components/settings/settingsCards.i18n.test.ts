import { describe, it, expect, afterEach, vi } from 'vitest';

// Стор темы при импорте подписывается на prefers-color-scheme — в jsdom
// matchMedia нет, подставляем минимальную заглушку до импорта компонентов.
vi.hoisted(() => {
	Object.defineProperty(window, 'matchMedia', {
		configurable: true,
		value: (query: string) => ({
			matches: false,
			media: query,
			addEventListener: () => {},
			removeEventListener: () => {},
			addListener: () => {},
			removeListener: () => {},
		}),
	});
});
import { render, screen, fireEvent } from '@testing-library/svelte';
import { flushSync } from 'svelte';
import ThemeSchemeCard from './ThemeSchemeCard.svelte';
import { locale } from '$lib/i18n';

afterEach(() => {
	locale.set('ru');
	localStorage.clear();
});

describe('ThemeSchemeCard i18n', () => {
	it('карточка «Внешний вид» переключается на английский', async () => {
		render(ThemeSchemeCard);
		expect(screen.getByText('Внешний вид')).toBeTruthy();
		expect(screen.getByText('Окраска иконок')).toBeTruthy();
		expect(screen.getByRole('button', { name: 'Гармоничная' })).toBeTruthy();

		locale.set('en');
		flushSync();

		expect(screen.getByText('Appearance')).toBeTruthy();
		expect(screen.getByText('Icon coloring')).toBeTruthy();
		expect(screen.getByRole('button', { name: 'Harmonious' })).toBeTruthy();
		expect(screen.getByText('Compact mode')).toBeTruthy();

		await fireEvent.click(screen.getByRole('button', { name: /Color scheme/ }));
		expect(
			screen.getByText('The classic AWGM theme with deep dark-blue shades.'),
		).toBeTruthy();
	});
});
