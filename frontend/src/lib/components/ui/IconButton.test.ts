import { render } from '@testing-library/svelte';
import { createRawSnippet } from 'svelte';
import { describe, expect, it } from 'vitest';
import IconButton from './IconButton.svelte';

const children = createRawSnippet(() => ({ render: () => '<svg></svg>' }));

describe('IconButton', () => {
	it.each([undefined, '/x'])('loading shows the loader instead of the icon (href %s)', (href) => {
		const { container } = render(IconButton, { ariaLabel: 'a', href, loading: true, children });
		expect(container.querySelector('.loader')).not.toBeNull();
		expect(container.querySelector('svg')).toBeNull();
	});
});
