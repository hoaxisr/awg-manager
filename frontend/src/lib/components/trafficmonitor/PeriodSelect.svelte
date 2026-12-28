<!-- Выбор периода истории трафика: на «Мониторе трафика» — все, в карточке туннеля — два. -->
<script lang="ts" module>
	import type { TrafficPeriod } from '$lib/api/system';
	import { m } from '$lib/i18n';

	export const PERIODS: Record<TrafficPeriod, () => string> = {
		'3m': m.traffic_period_3m,
		'1h': m.traffic_period_1h,
		'3h': m.traffic_period_3h,
		'24h': m.traffic_period_24h,
	};
</script>

<script lang="ts">
	import { SegmentedControl } from '$lib/components/ui';
	import type { TrafficHistory } from './state.svelte';

	interface Props {
		history: TrafficHistory;
		periods?: TrafficPeriod[];
	}

	let { history, periods = Object.keys(PERIODS) as TrafficPeriod[] }: Props = $props();

	const options = $derived(periods.map((value) => ({ value, label: PERIODS[value]() })));
</script>

<SegmentedControl value={history.period} {options} ariaLabel={m.traffic_period()} onchange={(v) => history.select(v)} />
