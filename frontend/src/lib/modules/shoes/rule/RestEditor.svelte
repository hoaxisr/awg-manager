<!-- «Всё остальное» отдельным видом: только «куда» — для устройств политик доступа. «Готово» кладёт в черновик. -->
<script lang="ts">
	import { untrack } from 'svelte';
	import { m } from '$lib/i18n';
	import type { CoreTunnel, Model, Nodes, ShoesState, Target } from '../api';
	import { noTarget } from '../model';
	import { targetKey } from '../targets';
	import RuleFrame from './RuleFrame.svelte';
	import TargetCard from './TargetCard.svelte';

	interface Props {
		model: Model;
		state: ShoesState | null;
		nodes: Nodes | null;
		tunnels: CoreTunnel[] | null;
		/** Идёт сохранение: черновик правок не принимает. */
		busy?: boolean;
		/** Есть ещё не взятое в черновик. */
		touched?: boolean;
		ondone: (rest: Target) => void;
		oncancel: () => void;
		/** Окно новой группы; созданная сразу выбирается направлением. */
		onnewgroup: (added: (tag: string) => void) => void;
	}

	let { model, state: s, nodes, tunnels, busy = false, touched = $bindable(false), ondone, oncancel, onnewgroup }: Props = $props();

	// Правка — своя, до «Готово»: перечитанные настройки её не трогают.
	const from = untrack(() => model.policy.rest);
	let target = $state.raw(from);
	$effect(() => {
		touched = targetKey(target) !== targetKey(from);
	});
</script>

<RuleFrame
	title={m.m_shoes_rule_rest()}
	description={m.m_shoes_rule_rest_policy()}
	icons={['globe']}
	ready={!busy && !noTarget(target)}
	why={noTarget(target) ? m.m_shoes_rule_need_where() : ''}
	ondone={() => ondone(target)}
	{oncancel}
>
	<div class="one">
		<TargetCard
			{target}
			{model}
			state={s}
			{nodes}
			{tunnels}
			onchange={(t) => (target = t)}
			onnewgroup={() => onnewgroup((group) => (target = { group }))}
		/>
	</div>
</RuleFrame>

<style>
	.one {
		max-width: 560px;
	}
</style>
