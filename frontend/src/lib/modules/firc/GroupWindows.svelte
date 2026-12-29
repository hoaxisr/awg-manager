<!-- Окна страницы группы: всё, что в них выбрано, уходит в черновик и пишется общей полосой «Сохранить». -->
<script lang="ts">
	import AudienceDrawer from '$lib/components/routing/AudienceDrawer.svelte';
	import AddRulesDrawer from './AddRulesDrawer.svelte';
	import { audienceOf, devicesOf, policiesOf, sameAudience, selectorOf } from './audienceData';
	import type { GroupEdit } from './groupsApi';
	import type { Group, GroupList, Hosts, Policy } from './groupTypes';
	import ListDrawer from './ListDrawer.svelte';
	import NameIconDrawer from '$lib/components/routing/NameIconDrawer.svelte';
	import type { TargetContext } from './targets';

	/** Что открыто; список — правка его. */
	export type GroupWindow = 'name' | 'lists' | 'rules' | 'devices' | GroupList;

	interface Props {
		open: GroupWindow | null;
		/** С правками. */
		group: Group;
		names: TargetContext;
		hosts: Hosts | null;
		policies: Policy[] | null;
		desync: boolean;
		onedit: (change: GroupEdit) => void;
		onclose: () => void;
	}

	let { open, group, names, hosts, policies, desync, onedit, onclose }: Props = $props();

	const audience = $derived(audienceOf(group.devices).value);

	function done(change: GroupEdit) {
		onedit(change);
		onclose();
	}
</script>

{#if open === 'name'}
	<NameIconDrawer name={group.name} icon={group.icon} ondone={done} {onclose} />
{:else if open === 'rules'}
	<AddRulesDrawer {group} {desync} ondone={(rules) => done({ rules: [...(group.rules ?? []), ...rules] })} {onclose} />
{:else if open === 'lists'}
	<ListDrawer {group} {names} ondone={(lists) => done({ lists: [...(group.lists ?? []), ...lists] })} {onclose} />
{:else if open && open !== 'devices'}
	<ListDrawer
		{group}
		{names}
		list={open}
		ondone={([next]) => done({ lists: (group.lists ?? []).map((l) => (l.id === next.id ? next : l)) })}
		{onclose}
	/>
{/if}

<AudienceDrawer
	open={open === 'devices'}
	value={audience}
	devices={hosts ? devicesOf(hosts) : []}
	policies={policiesOf(policies ?? [])}
	onsave={(next) => done(sameAudience(next, audience) ? {} : { devices: selectorOf(next) })}
	{onclose}
/>
