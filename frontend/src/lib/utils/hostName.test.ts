import { describe, expect, it } from 'vitest';
import { siteName } from './hostName';

describe('siteName', () => {
	it('takes the domain out of what was pasted', () => {
		expect(['https://Forum.Example/x?y#z', '*.cdn.example', 'news.example.', 'site.example:8443', '//a.example'].map(siteName)).toEqual([
			'forum.example', 'cdn.example', 'news.example', 'site.example', 'a.example',
		]);
	});

	it('letters outside ASCII become punycode, an address and a typo are not a domain', () => {
		expect(siteName('почта.example')).toBe('xn--80a1acny.example');
		expect(['192.0.2.1', 'но$т', ''].map(siteName)).toEqual([null, null, null]);
	});
});
