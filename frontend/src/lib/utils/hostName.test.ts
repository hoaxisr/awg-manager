import { describe, expect, it } from 'vitest';
import { siteName, siteText } from './hostName';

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

describe('siteText', () => {
	it('writes punycode with its letters and back', () => {
		for (const site of ['почта.example', 'форум.игры-для-всех.example', 'bücher.example', 'ü.example', '例え.example', 'a.example', 'новости1.cdn.example'])
			expect(siteText(siteName(site)!)).toBe(site);
	});

	it('what is not punycode stays as it came', () => {
		for (const odd of ['xn--.example', 'xn--a.example', 'xn--99999999.example', 'xn--abc$.example', 'forum.example']) expect(siteText(odd)).toBe(odd);
	});
});
