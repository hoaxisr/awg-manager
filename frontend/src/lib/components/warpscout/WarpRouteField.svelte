<script lang="ts">
	import { tick } from 'svelte';
	import { m } from '$lib/i18n';
	import { Dropdown, type DropdownOption } from '$lib/components/ui';
	import { notifications } from '$lib/stores/notifications';
	import type { FreeVpnState } from './freeVpnState.svelte';
	import { routeDisplayLabel } from './warpscoutUi';

	interface Props {
		st: FreeVpnState;
	}

	let { st }: Props = $props();

	const routes = $derived(st.ws?.routes ?? []);
	const defaultWan = $derived(st.ws?.defaultWan ?? '');
	// Пусто — основной WAN.
	const selected = $derived((st.ws?.config.scanInterface ?? '').trim());

	const groups = $derived([
		{
			label: m.warpscout_route_group_wan(),
			kind: 'wan',
			down: (name: string) => m.warpscout_route_no_link({ name }),
		},
		{
			label: m.warpscout_route_group_tunnels(),
			kind: 'tunnel',
			down: (name: string) => m.warpscout_route_stopped({ name }),
		},
		{
			label: m.warpscout_route_group_warp(),
			kind: 'warp',
			down: (name: string) => m.warpscout_route_stopped({ name }),
		},
	]);

	const options = $derived.by((): DropdownOption[] => {
		const out: DropdownOption[] = [
			{
				value: '',
				label: routeDisplayLabel(routes, defaultWan, ''),
				description: defaultWan
					? m.warpscout_route_pref_link({ name: defaultWan })
					: m.warpscout_route_ndms_prio(),
			},
		];
		for (const g of groups) {
			for (const r of routes.filter((x) => x.kind === g.kind)) {
				out.push({
					value: r.name,
					label: r.label || r.name,
					description: r.up ? r.name : g.down(r.name),
					group: g.label,
				});
			}
		}
		// Сохранённый интерфейс пропал из списка: показываем его как есть.
		if (selected && !routes.some((r) => r.name === selected)) {
			out.push({ value: selected, label: selected });
		}
		return out;
	});

	let rootEl = $state<HTMLDivElement | null>(null);

	// Маршрут сохраняется сразу, одним выбором.
	async function select(ifname: string): Promise<void> {
		if (ifname === selected) return;
		if (await st.saveConfig({ scanInterface: ifname || undefined })) {
			notifications.success(m.warpscout_route_saved({ label: routeDisplayLabel(routes, defaultWan, ifname) }));
		} else {
			// На время сохранения список выключен и теряет фокус — возвращаем его, а не бросаем в body.
			await tick();
			rootEl?.querySelector<HTMLButtonElement>('button[aria-haspopup="listbox"]')?.focus();
		}
	}
</script>

<div class="route-field" bind:this={rootEl}>
	<Dropdown
		label={m.freevpn_route_label()}
		help={m.warpscout_route_pop_hint()}
		value={selected}
		{options}
		disabled={st.saving}
		fullWidth
		onchange={select}
	/>
</div>

<style>
	.route-field {
		width: 100%;
		max-width: 350px;
	}
</style>
