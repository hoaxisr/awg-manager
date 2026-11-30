import { afterEach, describe, expect, it, vi } from 'vitest';
import '@testing-library/jest-dom/vitest';
import { cleanup, render, screen } from '@testing-library/svelte';
import { m } from '$lib/i18n';

const { isMockDevMode } = vi.hoisted(() => ({
	isMockDevMode: vi.fn(() => false),
}));

vi.mock('$lib/env', () => ({
	isMockDevMode,
}));

import DevelopFeedbackFab from './DevelopFeedbackFab.svelte';
import { developFeedbackFabVisible } from '$lib/stores/developFeedbackFab';

afterEach(() => {
	cleanup();
	developFeedbackFabVisible.set(true);
	isMockDevMode.mockReturnValue(false);
});

describe('DevelopFeedbackFab', () => {
	it('renders data-feedback-fab attribute when visible and omits button when hidden', () => {
		developFeedbackFabVisible.set(true);
		render(DevelopFeedbackFab);
		const btn = screen.getByRole('button', { name: m.layout_feedback_fab_aria() });
		expect(btn).toHaveAttribute('data-feedback-fab', 'true');

		cleanup();
		developFeedbackFabVisible.set(false);
		render(DevelopFeedbackFab);
		expect(screen.queryByRole('button', { name: m.layout_feedback_fab_aria() })).not.toBeInTheDocument();
	});
});
