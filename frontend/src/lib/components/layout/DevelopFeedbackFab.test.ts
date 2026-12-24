import { expect, it, vi } from 'vitest';
import { render } from '@testing-library/svelte';
import { ruleFor } from '$lib/test-utils/cssRules';
import fabSource from './DevelopFeedbackFab.svelte?raw';
import keysSource from '$lib/modules/terminal/TerminalKeys.svelte?raw';

vi.hoisted(() => vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener() {}, removeEventListener() {} })));
vi.mock('$app/navigation', () => ({ goto: vi.fn() }));
vi.mock('$lib/env', () => ({ isMockDevMode: () => false }));

import DevelopFeedbackFab from './DevelopFeedbackFab.svelte';
import TerminalKeys from '$lib/modules/terminal/TerminalKeys.svelte';

it('ряд клавиш терминала поднимает «!» над собой', () => {
	const { container } = render(DevelopFeedbackFab);
	const keys = render(TerminalKeys, { props: { ctrl: false, onctrl: () => {}, onkey: () => {} } });
	const fab = ruleFor(fabSource, '.fab', container.querySelector('.fab'));
	expect(fab).toMatch(/bottom:\s*calc\(1\.25rem \+ var\(--fab-lift, 0px\)\)/);

	const [, selector, lift] = /:global\((:root:has\(\.[\w-]+\))\)\s*\{\s*--fab-lift:\s*(\d+)px/.exec(keysSource)!;
	expect(document.documentElement.matches(selector)).toBe(true);
	const key = Number(/height:\s*(\d+)px/.exec(ruleFor(keysSource, 'button', keys.container.querySelector('button')))![1]);
	expect(Number(lift)).toBeGreaterThan(key);
});
