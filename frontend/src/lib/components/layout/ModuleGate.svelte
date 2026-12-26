<!-- Состояние компонента на месте его страницы (panel.md B20). Заглушка: вид, тексты и кнопки — задача 14. -->
<script lang="ts">
	import { locale, m } from '$lib/i18n';
	import type { GateCard } from '$lib/shell/gate';
	import PageContainer from './PageContainer.svelte';
	import PageHeader from './PageHeader.svelte';

	let { gate }: { gate: GateCard } = $props();

	const named = $derived(gate.row ?? gate.entry ?? gate.external ?? (gate.operation?.name === gate.module ? gate.operation : undefined));
	const title = $derived(gate.view === 'unknown' ? m.page_not_found() : (named?.title?.[locale.current] ?? gate.module));

	const STATES: Record<GateCard['view'], () => string> = {
		absent: m.components_mark_absent,
		unknown: () => '',
		stopped: m.components_state_stopped,
		starting: m.components_state_starting,
		waiting: () => m.components_state_waiting({ what: gate.row?.waitingFor?.id ?? '' }),
		failed: m.components_state_failed,
		outdated: m.components_state_outdated,
		busy: () => (gate.operation?.kind === 'uninstall' ? m.components_state_removing() : m.components_state_installing()),
	};
</script>

<!-- PageHeader со своим `title` заголовок вкладки не ставит: остался бы от прежней страницы. -->
<svelte:head><title>{title} - AWG Manager</title></svelte:head>

<PageContainer>
	<PageHeader {title} />
	<p>{STATES[gate.view]()}</p>
</PageContainer>
