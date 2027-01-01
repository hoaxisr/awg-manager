<!-- Выход компонента остановлен: что это значит для устройств политики. Сам компонент не трогается. -->
<script lang="ts">
	import Notice from '$lib/components/routing/Notice.svelte';
	import { locale, m } from '$lib/i18n';
	import { modules } from '$lib/stores/modules';
	import type { Policy, State } from './types';
	import { connectionOf } from './words';

	let { policy, state }: { policy: Policy; state: State } = $props();

	const down = $derived(
		policy.exits.flatMap((e) => {
			const c = connectionOf(state, e.interface);
			if (e.held || c?.up !== false || c.owner.kind !== 'module') return [];
			const { name, title } = c.owner;
			return [{ id: e.interface, title: title[locale.current], href: $modules.data?.find((r) => r.name === name)?.menu[0]?.href }];
		}),
	);
</script>

{#each down as x (x.id)}
	<Notice tone="warn">
		{policy.exits.length === 1 ? m.m_policies_down_only({ title: x.title }) : m.m_policies_down_module({ title: x.title })}
		{#if x.href}<a href={x.href}>{m.m_policies_open_module({ title: x.title })}</a>{/if}
	</Notice>
{/each}
