/**
 * Подключение через другой выход (поле `detour`): кого можно выбрать и жив ли
 * выбранный. Всё считается по уже загруженным сторам.
 */
import type { AWGTagInfo, SingboxTunnel } from '$lib/types';
import type { TunnelsSnapshot } from '$lib/stores/tunnels';
import {
	buildOutboundOptions,
	type OutboundGroup,
} from '$lib/components/routing/singboxRouter/outboundOptions';

/** Копия outbound'а с новой привязкой и выходом; пустое значение убирает поле. */
export function withEgress(
	outbound: Record<string, unknown>,
	bindInterface: string,
	detour: string,
): Record<string, unknown> {
	const { bind_interface: _bind, detour: _detour, ...rest } = outbound;
	return {
		...rest,
		...(bindInterface && { bind_interface: bindInterface }),
		...(detour && { detour }),
	};
}

/** Идёт ли `tag` (сам или по цепочке) через `target`. Кольцо обрывается. */
function goesThrough(tag: string, target: string, tunnels: SingboxTunnel[]): boolean {
	const seen = new Set<string>();
	let cur: string | undefined = tag;
	while (cur && !seen.has(cur)) {
		if (cur === target) return true;
		seen.add(cur);
		cur = tunnels.find((t) => t.tag === cur)?.detour;
	}
	return false;
}

/** Типы туннелей, через которые сервер подключаться не даёт. */
const NOT_A_TARGET = ['direct', 'desync', 'desync2', 'selector', 'urltest', 'fallback'];

/** Группы выходов AWG и туннелей; без себя и тех, кто уже идёт через себя. */
export function detourChoices(
	awg: AWGTagInfo[],
	tunnels: SingboxTunnel[],
	selfTag: string,
): OutboundGroup[] {
	const free = tunnels.filter(
		(t) =>
			!NOT_A_TARGET.includes(t.protocol) && !(selfTag && goesThrough(t.tag, selfTag, tunnels)),
	);
	return buildOutboundOptions(awg, free, [], false);
}

/** Есть ли интерфейс в системе, по имени. Чего нет в снимке — о том не судим. */
export function interfaceUp(snap: TunnelsSnapshot | null): Map<string, boolean> {
	const down = ['stopped', 'disabled', 'needs_start', 'not_created'];
	const up = new Map<string, boolean>();
	for (const t of snap?.system ?? []) up.set(t.interfaceName, t.status === 'up');
	for (const t of snap?.tunnels ?? []) {
		if (t.interfaceName) up.set(t.interfaceName, !down.includes(t.status));
	}
	return up;
}

/** Подпись выхода и не работает ли он (сам или выход, через который идёт он). */
export function detourState(
	tag: string,
	awg: AWGTagInfo[],
	tunnels: SingboxTunnel[],
	up: Map<string, boolean>,
): { name: string; broken: boolean } {
	const seen = new Set<string>();
	let cur: string | undefined = tag;
	let broken = false;
	while (cur && !seen.has(cur)) {
		seen.add(cur);
		const out = awg.find((a) => a.tag === cur);
		if (out) {
			broken = up.get(out.iface) === false;
			break;
		}
		cur = tunnels.find((t) => t.tag === cur)?.detour;
	}
	return { name: awg.find((a) => a.tag === tag)?.label ?? tag, broken };
}
