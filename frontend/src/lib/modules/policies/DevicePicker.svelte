<!-- «Добавить устройства»: из любой политики и из «по умолчанию»; переезд сказан в строке. -->
<script lang="ts">
	import { Checkbox } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import { matches } from '$lib/utils/audience';
	import PickDrawer from './PickDrawer.svelte';
	import type { Writes } from './state.svelte';
	import type { Device, Policy, State } from './types';
	import { deviceNote, policyTitle } from './words';

	let { policy, state: data, writes, onclose }: { policy: Policy; state: State; writes: Writes; onclose: () => void } = $props();

	let chosen = $state.raw<string[]>([]);
	let search = $state('');
	let offline = $state(true);

	const others = $derived(data.devices.filter((d) => d.policy !== policy.name));
	const shown = $derived(
		others.filter((d) => (offline || d.online || chosen.includes(d.mac)) && matches({ key: d.mac, name: d.name, address: d.address, online: d.online }, search)),
	);

	function row(d: Device) {
		const more = [
			d.policy ? m.m_policies_now_in({ name: policyTitle(data, d.policy) }) : '',
			d.name ? '' : m.m_policies_unnamed(),
			d.registered ? '' : m.m_policies_unregistered(),
		];
		return { key: d.mac, title: d.name || d.mac, note: deviceNote(data, d, ...more), online: d.online, disabled: !d.registered };
	}

	const add = (added: string[]) => writes.devices(Object.fromEntries(added.map((mac) => [mac, policy.name])));
</script>

<PickDrawer
	title={m.m_policies_add_devices()}
	rows={shown.map(row)}
	available={others.map((d) => d.mac)}
	bind:chosen
	doneLabel={(count) => m.m_policies_add_count({ count })}
	{writes}
	onadd={add}
	{onclose}
	{search}
	onsearch={(v) => (search = v)}
	nothing={shown.length === 0 && !!search.trim()}
>
	{#snippet filters()}<Checkbox label={m.m_policies_show_offline()} checked={offline} onchange={(on) => (offline = on)} />{/snippet}
</PickDrawer>
