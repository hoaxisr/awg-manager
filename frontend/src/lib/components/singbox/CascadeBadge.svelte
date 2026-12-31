<!-- Метка «через {выход}» на карточках туннеля и подписки. -->
<script lang="ts">
	import { m } from '$lib/i18n';
	import { Badge } from '$lib/components/ui';
	import { awgTags } from '$lib/stores/awgTags';
	import { singboxTunnels } from '$lib/stores/singbox';
	import { tunnels } from '$lib/stores/tunnels';
	import { detourState, interfaceUp } from '$lib/utils/cascade';

	interface Props {
		detour: string;
	}

	let { detour }: Props = $props();

	const state = $derived(
		detourState(detour, $awgTags.data ?? [], $singboxTunnels.data ?? [], interfaceUp($tunnels.data)),
	);
</script>

<span class="via">
	<Badge
		variant={state.broken ? 'warning' : 'muted'}
		size="sm"
		title={state.broken ? m.singbox_via_badge_down({ name: state.name }) : m.singbox_via_badge_title()}
	>
		<span class="via-text">{m.singbox_via_badge({ name: state.name })}</span>
	</Badge>
</span>

<style>
	.via,
	.via :global(.badge) {
		display: inline-flex;
		min-width: 0;
		max-width: 100%;
	}
	.via-text {
		overflow: hidden;
		text-overflow: ellipsis;
	}
</style>
