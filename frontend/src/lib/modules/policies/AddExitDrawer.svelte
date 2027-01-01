<!-- «Добавить выход»: подключения, через которые роутер может выходить в интернет; встают последними. -->
<script lang="ts">
	import DeviceChecklist from '$lib/components/routing/DeviceChecklist.svelte';
	import EditDrawer from '$lib/components/routing/EditDrawer.svelte';
	import { locale, m } from '$lib/i18n';
	import type { Writes } from './state.svelte';
	import type { Connection, Policy, State } from './types';
	import WriteProblem from './WriteProblem.svelte';

	let { policy, state: data, writes, onclose }: { policy: Policy; state: State; writes: Writes; onclose: () => void } = $props();

	let chosen = $state.raw<string[]>([]);
	const free = $derived(data.connections.filter((c) => !policy.exits.some((e) => e.interface === c.interface)));
	const added = $derived(free.map((c) => c.interface).filter((id) => chosen.includes(id)));

	function note(c: Connection) {
		if (c.owner.kind === 'tunnel') return c.up ? m.m_policies_exit_tunnel() : m.m_policies_exit_tunnel_off();
		if (c.owner.kind === 'module') return m.m_policies_add_module({ title: c.owner.title[locale.current] });
		return m.m_policies_exit_router({ interface: c.interface });
	}

	const rows = $derived(
		free.map((c) => ({ key: c.interface, title: c.title || c.interface, note: note(c), online: c.up, checked: chosen.includes(c.interface) })),
	);

	async function add() {
		if (await writes.edit(policy, { exits: [...policy.exits.map((e) => e.interface), ...added] })) onclose();
	}
</script>

<EditDrawer title={m.m_policies_add_exit()} doneLabel={m.common_add()} ready={added.length > 0 && !writes.request.busy} touched={added.length > 0} ondone={add} {onclose}>
	{#if free.length > 0}
		<p class="kv-desc">{m.m_policies_add_exit_desc()}</p>
		<DeviceChecklist {rows} onmark={(id, on) => (chosen = on ? [...chosen, id] : chosen.filter((x) => x !== id))} />
	{:else}
		<p class="kv-desc">{m.m_policies_add_exit_none()}</p>
	{/if}
	{#snippet note()}<WriteProblem {writes} />{/snippet}
</EditDrawer>
