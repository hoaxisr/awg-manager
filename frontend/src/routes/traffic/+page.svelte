<script lang="ts">
	import { PageContainer, PageHeader } from '$lib/components/layout';
	import { TrafficMonitor } from '$lib/components/trafficmonitor';
	import { m } from '$lib/i18n';
</script>

<PageContainer width="full">
	<PageHeader description={m.traffic_monitor_desc()} />
	<TrafficMonitor />
</PageContainer>
