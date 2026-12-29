import { describe, expect, it } from 'vitest';
import { m } from '$lib/i18n';
import { skipOf, whyOf } from './nodeWhy';

describe('почему узел не отвечает', () => {
	// Мутации: показать текст fircd вместо слов; чужой код перевести; оставить дыру вместо числа; не чистить адрес.
	it('words the known codes and keeps the rest', () => {
		expect(whyOf({ why: 'handshake timeout', code: 'tcp_timeout' })).toBe(m.m_firc_why_tcp_timeout());
		expect(whyOf({ why: 'x', code: 'h2_status', arg: '403' })).toBe(m.m_firc_why_h2_status({ arg: '403' }));
		expect(whyOf({ why: 'node answered oddly', code: 'h2_status' })).toBe('node answered oddly');
		expect(whyOf({ why: 'no', code: 'target_unreachable', arg: 'a.com' })).toBe(`${m.m_firc_why_target_unreachable()}: a.com`);
		expect(whyOf({ why: 'bad record http://h/s', code: 'tls' })).toBe(`${m.m_firc_why_tls()}: bad record …`);
		expect(whyOf({ why: 'new thing http://h/s', code: 'other' })).toBe('new thing …');
		expect(whyOf({ why: 'as is', code: 'constructor' })).toBe('as is');
		expect(whyOf(undefined)).toBeUndefined();
	});

	// Мутации: показать только слова fircd; потерять одно из двух переведённых исключений; не чистить адрес.
	it('words why a node is skipped, keeping the daemon text apart', () => {
		expect(skipOf('over the 256-node limit')).toEqual({ why: m.m_firc_skip_limit() });
		expect(skipOf('cannot parse the link')).toEqual({ why: m.m_firc_skip_link() });
		expect(skipOf('no http://h/s here')).toEqual({ why: m.m_firc_skip_other(), whyMore: 'no … here' });
	});
});
