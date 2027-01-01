<!-- «Добавить выход»: подключения, через которые роутер может выходить в интернет; встают последними. -->
<script lang="ts">
	import { locale, m } from '$lib/i18n';
	import PickDrawer from './PickDrawer.svelte';
	import type { Writes } from './state.svelte';
	import type { Connection, Policy, State } from './types';

	let { policy, state: data, writes, onclose }: { policy: Policy; state: State; writes: Writes; onclose: () => void } = $props();

	let chosen = $state.raw<string[]>([]);
	const free = $derived(data.connections.filter((c) => !policy.exits.some((e) => e.interface === c.interface)));

	function note(c: Connection) {
		if (c.owner.kind === 'tunnel') return c.up ? m.m_policies_exit_tunnel() : m.m_policies_exit_tunnel_off();
		if (c.owner.kind === 'module') return m.m_policies_add_module({ title: c.owner.title[locale.current] });
		return m.m_policies_exit_router({ interface: c.interface });
	}

	const add = (added: string[]) => writes.edit(policy, { exits: [...policy.exits.map((e) => e.interface), ...added] });
</script>

<PickDrawer
	title={m.m_policies_add_exit()}
	rows={free.map((c) => ({ key: c.interface, title: c.title || c.interface, note: note(c), online: c.up }))}
	available={free.map((c) => c.interface)}
	bind:chosen
	{writes}
	onadd={add}
	{onclose}
>
	<p class="kv-desc">{free.length > 0 ? m.m_policies_add_exit_desc() : m.m_policies_add_exit_none()}</p>
</PickDrawer>
