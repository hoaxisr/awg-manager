<script lang="ts">
	import { PageContainer, PageHeader } from '$lib/components/layout';
	import { TrafficMonitor } from '$lib/components/trafficmonitor';
	import { m } from '$lib/i18n';
</script>

<svelte:head>
	<title>{m.nav_item_traffic()} - AWG Manager</title>
</svelte:head>

<PageContainer width="full">
	<PageHeader title={m.nav_item_traffic()} description={m.traffic_monitor_desc()} />
	<TrafficMonitor />
</PageContainer>
