<!-- «Добавить сайты и адреса»: добавленное уходит в черновик группы. -->
<script lang="ts">
	import EditDrawer from '$lib/components/routing/EditDrawer.svelte';
	import { m } from '$lib/i18n';
	import type { Group, Rule } from './groupTypes';
	import RuleLinesFields from './RuleLinesFields.svelte';

	interface Props {
		group: Group;
		desync: boolean;
		ondone: (rules: Rule[]) => void;
		onclose: () => void;
	}

	let { group, desync, ondone, onclose }: Props = $props();

	let text = $state('');
	let rules = $state.raw<Rule[]>([]);
</script>

<EditDrawer
	title={m.m_firc_add_rules_title()}
	ready={rules.length > 0}
	touched={text.trim() !== ''}
	doneLabel={rules.length ? m.m_firc_add_count({ count: rules.length }) : m.common_add()}
	ondone={() => ondone(rules)}
	{onclose}
>
	<RuleLinesFields {group} {desync} bind:text bind:rules />
</EditDrawer>
