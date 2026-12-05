import { m } from '$lib/i18n';
import type { DropdownOption } from '$lib/components/ui';
import type { EgressOptionsData, EgressTargetOption } from '$lib/types';
import { bindInterfaceLabel } from './bindInterface';

export interface EgressSelection {
	bindInterface: string;
	detour: string;
}

const BIND_PREFIX = 'bind:';
const DETOUR_PREFIX = 'detour:';

export function encodeEgressValue(bindInterface = '', detour = ''): string {
	const d = detour.trim();
	if (d) return `${DETOUR_PREFIX}${d}`;
	const b = bindInterface.trim();
	if (b) return `${BIND_PREFIX}${b}`;
	return '';
}

export function decodeEgressValue(value: string): EgressSelection {
	if (value.startsWith(BIND_PREFIX)) {
		return { bindInterface: value.slice(BIND_PREFIX.length), detour: '' };
	}
	if (value.startsWith(DETOUR_PREFIX)) {
		return { bindInterface: '', detour: value.slice(DETOUR_PREFIX.length) };
	}
	return { bindInterface: '', detour: '' };
}

function targetDescription(item: EgressTargetOption): string | undefined {
	const parts: string[] = [];
	if (item.subtitle) parts.push(item.subtitle);
	if (!item.enabled) parts.push(m.singbox_egress_off_note());
	else if (!item.running) parts.push(m.singbox_egress_stopped_note());
	if (item.disabledReason) parts.push(item.disabledReason);
	return parts.length > 0 ? parts.join(' · ') : undefined;
}

export function buildEgressDropdownOptions(
	data: EgressOptionsData | null,
	currentBind = '',
	currentDetour = '',
): DropdownOption[] {
	const opts: DropdownOption[] = [{ value: '', label: m.singbox_bind_default_auto() }];
	const knownBind = new Set<string>();
	const knownDetour = new Set<string>();

	if (data) {
		const ifaceGroup = m.singbox_egress_group_interfaces();
		for (const iface of data.interfaces) {
			knownBind.add(iface.name);
			opts.push({
				value: `${BIND_PREFIX}${iface.name}`,
				label: bindInterfaceLabel(iface),
				description: iface.foreign ? m.routing_singbox_outbound_foreign_group() : undefined,
				group: ifaceGroup,
			});
		}

		const pushTargetGroup = (items: EgressTargetOption[], groupLabel: string) => {
			for (const item of items) {
				knownDetour.add(item.tag);
				opts.push({
					value: `${DETOUR_PREFIX}${item.tag}`,
					label: item.label || item.tag,
					description: targetDescription(item),
					disabled: item.disabled === true,
					group: groupLabel,
				});
			}
		};

		pushTargetGroup(data.awg, m.singbox_egress_group_awg());
		pushTargetGroup(data.tunnels, m.singbox_egress_group_tunnels());
		pushTargetGroup(data.subscriptions, m.singbox_egress_group_subscriptions());
		pushTargetGroup(data.subscriptionGroups, m.singbox_egress_group_sub_groups());
	}

	const trimmedBind = currentBind.trim();
	if (trimmedBind && !knownBind.has(trimmedBind)) {
		opts.push({
			value: `${BIND_PREFIX}${trimmedBind}`,
			label: m.singbox_egress_unknown_bind({ name: trimmedBind }),
			group: m.singbox_egress_group_interfaces(),
		});
	}

	const trimmedDetour = currentDetour.trim();
	if (trimmedDetour && !knownDetour.has(trimmedDetour)) {
		opts.push({
			value: `${DETOUR_PREFIX}${trimmedDetour}`,
			label: m.singbox_egress_unknown_detour({ tag: trimmedDetour }),
			group: m.singbox_egress_group_tunnels(),
		});
	}

	return opts;
}

export function formatEgressBadge(
	bindInterface?: string,
	detour?: string,
	degraded?: boolean,
	cascadeIface?: string,
): string | null {
	const d = detour?.trim();
	if (d) {
		const target = cascadeIface?.trim() || d;
		return degraded
			? m.singbox_cascade_badge_degraded({ target })
			: m.singbox_egress_bind_badge({ iface: target });
	}
	const b = bindInterface?.trim();
	if (b) {
		return m.singbox_egress_bind_badge({ iface: b });
	}
	return null;
}
