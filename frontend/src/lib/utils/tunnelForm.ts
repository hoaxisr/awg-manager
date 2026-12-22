// Форма карточки туннеля: туннель → поля, поля → запрос, проверка перед отправкой.
import { editTunnelSchema, type EditTunnel } from '$lib/schemas/tunnel';
import type { AWGTunnel, TunnelObfuscator } from '$lib/types';

export type TunnelFormErrors = Partial<Record<string, string[]>>;

/** Адрес хранится одной строкой «v4, v6», а в форме это два поля. */
export function splitAddress(address: string): { v4: string; v6: string } {
	const parts = address.split(',').map((s) => s.trim());
	return { v4: parts.find((p) => !p.includes(':')) ?? '', v6: parts.find((p) => p.includes(':')) ?? '' };
}

export function joinAddress(v4: string, v6: string): string {
	return [v4.trim(), v6.trim()].filter(Boolean).join(', ');
}

export function formFromTunnel(t: AWGTunnel): EditTunnel {
	const i = t.interface;
	const { v4, v6 } = splitAddress(i.address);
	return {
		name: t.name,
		ispInterface: '',
		address: joinAddress(v4, v6),
		mtu: i.mtu || 1280,
		dns: i.dns || '',
		jc: i.jc ?? 4,
		jmin: i.jmin ?? 40,
		jmax: i.jmax ?? 70,
		s1: i.s1 ?? 0,
		s2: i.s2 ?? 0,
		s3: i.s3 ?? 0,
		s4: i.s4 ?? 0,
		h1: i.h1 ?? '',
		h2: i.h2 ?? '',
		h3: i.h3 ?? '',
		h4: i.h4 ?? '',
		i1: i.i1 || '',
		i2: i.i2 || '',
		i3: i.i3 || '',
		i4: i.i4 || '',
		i5: i.i5 || '',
		headerProtectionKey: i.headerProtectionKey || '',
		contentPaddingAddition: i.contentPaddingAddition || '',
		rekeyAfterTime: i.rekeyAfterTime || '',
		rekeyTimeout: i.rekeyTimeout || '',
		rejectAfterTime: i.rejectAfterTime || '',
		keepaliveTimeout: i.keepaliveTimeout || '',
		maxHandshakeAttempts: i.maxHandshakeAttempts || '',
		// AWG 3.1 flags: read-only in the editor, shown only when the imported
		// config carries them. payloadFromForm keeps them via the interface spread.
		randomTrailers: i.randomTrailers ?? false,
		disableCookies: i.disableCookies ?? false,
		endpoint: t.peer.endpoint,
		allowedIPs: t.peer.allowedIPs.join(', '),
		persistentKeepalive: String(t.peer.persistentKeepalive ?? 25),
	};
}

export function payloadFromForm(form: EditTunnel, tunnel: AWGTunnel, obf: TunnelObfuscator | null): Partial<AWGTunnel> {
	return {
		name: form.name,
		interface: {
			...tunnel.interface,
			address: form.address,
			mtu: form.mtu,
			dns: form.dns || undefined,
			jc: form.jc, jmin: form.jmin, jmax: form.jmax,
			s1: form.s1, s2: form.s2, s3: form.s3, s4: form.s4,
			h1: form.h1, h2: form.h2, h3: form.h3, h4: form.h4,
			i1: form.i1 || undefined,
			i2: form.i2 || undefined,
			i3: form.i3 || undefined,
			i4: form.i4 || undefined,
			i5: form.i5 || undefined,
			headerProtectionKey: form.headerProtectionKey || undefined,
			contentPaddingAddition: form.contentPaddingAddition || undefined,
			rekeyAfterTime: form.rekeyAfterTime || undefined,
			rekeyTimeout: form.rekeyTimeout || undefined,
			rejectAfterTime: form.rejectAfterTime || undefined,
			keepaliveTimeout: form.keepaliveTimeout || undefined,
			maxHandshakeAttempts: form.maxHandshakeAttempts || undefined,
		},
		...(obf ? { obfuscator: { ...obf, idleTimeout: obf.idleTimeout || undefined, obfuscateBytes: obf.obfuscateBytes || undefined } } : {}),
		peer: {
			...tunnel.peer,
			// У обфусцированного туннеля endpoint — локальный релей, его не правят.
			endpoint: obf ? tunnel.peer.endpoint : form.endpoint.trim(),
			allowedIPs: form.allowedIPs.split(',').map((ip) => ip.trim()).filter(Boolean),
			persistentKeepalive: form.persistentKeepalive,
		},
	};
}

/** Поля, от которых зависит проверка чужого поля: ошибка появляется и от их правки. */
const DEPENDS: Record<string, (keyof EditTunnel)[]> = {
	headerProtectionKey: ['headerProtectionKey', 's1', 's2', 's3', 's4'],
	i1: ['i1', 'i2', 'i3', 'i4', 'i5'],
};

/**
 * Ошибки полей, которые правил человек. Значение, пришедшее с туннелем,
 * сохранять не мешаем: туннель с ним уже работает.
 */
export function tunnelFormErrors(form: EditTunnel, base: EditTunnel, obfuscated: boolean): TunnelFormErrors {
	const result = editTunnelSchema.safeParse(form);
	if (result.success) return {};
	const errors: TunnelFormErrors = {};
	for (const issue of result.error.issues) {
		const field = String(issue.path[0]) as keyof EditTunnel;
		if (field === 'endpoint' && obfuscated) continue;
		if (!(DEPENDS[field] ?? [field]).some((f) => form[f] !== base[f])) continue;
		(errors[field] ??= []).push(issue.message);
	}
	return errors;
}

const BASIC = new Set(['name', 'address', 'mtu', 'dns', 'endpoint', 'allowedIPs', 'persistentKeepalive']);

/** Вкладка, на которой видна первая ошибка. */
export function errorTab(errors: TunnelFormErrors): 'basic' | 'obfuscation' {
	return Object.keys(errors).some((f) => BASIC.has(f)) ? 'basic' : 'obfuscation';
}
