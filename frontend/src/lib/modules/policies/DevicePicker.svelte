<!-- «Добавить устройства»: из любой политики и из «по умолчанию»; переезд сказан в строке. -->
<script lang="ts">
	import DeviceChecklist from '$lib/components/routing/DeviceChecklist.svelte';
	import EditDrawer from '$lib/components/routing/EditDrawer.svelte';
	import { Checkbox } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import { matches } from '$lib/utils/audience';
	import type { Writes } from './state.svelte';
	import type { Device, Policy, State } from './types';
	import { deviceNote, policyTitle } from './words';
	import WriteProblem from './WriteProblem.svelte';

	let { policy, state: data, writes, onclose }: { policy: Policy; state: State; writes: Writes; onclose: () => void } = $props();

	let chosen = $state.raw<string[]>([]);
	let search = $state('');
	let offline = $state(true);

	const others = $derived(data.devices.filter((d) => d.policy !== policy.name));
	const shown = $derived(
		others.filter((d) => (offline || d.online || chosen.includes(d.mac)) && matches({ key: d.mac, name: d.name, address: d.address, online: d.online }, search)),
	);
	const added = $derived(others.map((d) => d.mac).filter((mac) => chosen.includes(mac)));

	function row(d: Device) {
		const more = [
			d.policy ? m.m_policies_now_in({ name: policyTitle(data, d.policy) }) : '',
			d.name ? '' : m.m_policies_unnamed(),
			d.registered ? '' : m.m_policies_unregistered(),
		];
		return { key: d.mac, title: d.name || d.mac, note: deviceNote(d, ...more), online: d.online, checked: chosen.includes(d.mac), disabled: !d.registered };
	}

	async function add() {
		if (await writes.devices(Object.fromEntries(added.map((mac) => [mac, policy.name])))) onclose();
	}
</script>

<EditDrawer
	title={m.m_policies_add_devices()}
	doneLabel={added.length ? m.m_policies_add_count({ count: added.length }) : m.common_add()}
	ready={added.length > 0 && !writes.request.busy}
	touched={added.length > 0}
	ondone={add}
	{onclose}
>
	<DeviceChecklist
		rows={shown.map(row)}
		onmark={(mac, on) => (chosen = on ? [...chosen, mac] : chosen.filter((x) => x !== mac))}
		{search}
		onsearch={(v) => (search = v)}
		nothing={shown.length === 0 && !!search.trim()}
	>
		{#snippet filters()}<Checkbox label={m.m_policies_show_offline()} checked={offline} onchange={(on) => (offline = on)} />{/snippet}
	</DeviceChecklist>
	{#snippet note()}<WriteProblem {writes} />{/snippet}
</EditDrawer>
