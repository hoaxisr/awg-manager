<script lang="ts">
	import { formatBitRate, formatChartRate } from '$lib/utils/format';
	import { m } from '$lib/i18n';

	interface Props {
		rxRates: number[];
		txRates: number[];
		height?: number;
		/** Время левого/правого края окна — подписи в нижних углах. */
		startLabel?: string;
		endLabel?: string;
		/** Текущая скорость, байт/с; без неё — последняя точка ряда. */
		currentRx?: number;
		currentTx?: number;
		/** Fires on click over the chart area — used by host to open detail modal. */
		onclick?: () => void;
	}

	let { rxRates, txRates, height = 100, startLabel, endLabel, currentRx: curRx, currentTx: curTx, onclick }: Props = $props();

	// Эталон — график соединений роутера: рамка пунктиром, сплошная база, без сетки,
	// ломаные в 1 px с градиентной заливкой. Градиенту нужен свой id на экземпляр.
	const uid = `tc${Math.random().toString(36).slice(2, 8)}`;

	const CHART_W = 300;
	const PAD_TOP = 3;
	const PAD_BOTTOM = 1;

	let len = $derived(Math.min(rxRates.length, txRates.length));
	let hasData = $derived(len >= 2);

	// Шкала — «красивый» максимум 1/2/5 × 10ⁿ бит/с не ниже пика обоих рядов.
	let scaleMax = $derived.by(() => {
		let peak = 1000;
		for (let i = 0; i < len; i++) peak = Math.max(peak, rxRates[i] * 8, txRates[i] * 8);
		const pow = Math.pow(10, Math.floor(Math.log10(peak)));
		const n = peak / pow;
		return (n <= 1 ? 1 : n <= 2 ? 2 : n <= 5 ? 5 : 10) * pow;
	});

	let currentRx = $derived(curRx ?? (hasData ? rxRates[len - 1] : 0));
	let currentTx = $derived(curTx ?? (hasData ? txRates[len - 1] : 0));

	function fmtRate(bytesPerSec: number): string {
		return hasData ? formatChartRate(bytesPerSec) : '—';
	}

	function rateToY(rate: number): number {
		const innerH = height - PAD_TOP - PAD_BOTTOM;
		return height - PAD_BOTTOM - ((rate * 8) / scaleMax) * innerH;
	}

	// Ломаная: точки соединены прямыми, без сглаживания.
	function buildLine(rates: number[]): string {
		if (len < 2) return '';
		const step = CHART_W / (len - 1);
		let d = '';
		for (let i = 0; i < len; i++) {
			d += `${i === 0 ? 'M' : 'L'}${(i * step).toFixed(1)},${rateToY(rates[i]).toFixed(1)} `;
		}
		return d.trim();
	}

	function buildArea(line: string): string {
		if (!line) return '';
		const baseY = (height - PAD_BOTTOM).toFixed(1);
		return `${line} L${CHART_W},${baseY} L0,${baseY} Z`;
	}

	let rxLine = $derived(buildLine(rxRates));
	let txLine = $derived(buildLine(txRates));
	let rxArea = $derived(buildArea(rxLine));
	let txArea = $derived(buildArea(txLine));
</script>

<!-- svelte-ignore a11y_no_static_element_interactions, a11y_no_noninteractive_tabindex -->
<div
	class="traffic-chart"
	class:clickable={!!onclick}
	role={onclick ? 'button' : undefined}
	tabindex={onclick ? 0 : undefined}
	onclick={onclick}
	onkeydown={onclick
		? (e) => {
				if (e.key === 'Enter' || e.key === ' ') {
					e.preventDefault();
					onclick();
				}
			}
		: undefined}
	aria-label={onclick ? m.ui_traffic_chart_open_detail() : undefined}
>
	<div class="plot">
		<svg
			class="chart-svg"
			viewBox={`0 0 ${CHART_W} ${height}`}
			preserveAspectRatio="none"
			aria-hidden="true"
		>
			<defs>
				<linearGradient id="{uid}-rx" x1="0" y1="0" x2="0" y2="1">
					<stop offset="0%" stop-color="var(--tc-rx)" stop-opacity="0.45" />
					<stop offset="100%" stop-color="var(--tc-rx)" stop-opacity="0" />
				</linearGradient>
				<linearGradient id="{uid}-tx" x1="0" y1="0" x2="0" y2="1">
					<stop offset="0%" stop-color="var(--tc-tx)" stop-opacity="0.45" />
					<stop offset="100%" stop-color="var(--tc-tx)" stop-opacity="0" />
				</linearGradient>
			</defs>
			{#if hasData}
				<path d={rxArea} fill="url(#{uid}-rx)" />
				<path d={rxLine} fill="none" stroke="var(--tc-rx)" stroke-width="1" vector-effect="non-scaling-stroke" />
				<path d={txArea} fill="url(#{uid}-tx)" />
				<path d={txLine} fill="none" stroke="var(--tc-tx)" stroke-width="1" vector-effect="non-scaling-stroke" />
			{/if}
			<rect
				class="frame"
				x="0.5"
				y="0.5"
				width={CHART_W - 1}
				height={height - 1}
				fill="none"
				stroke-width="1"
				stroke-dasharray="2 2"
				vector-effect="non-scaling-stroke"
			/>
			<line
				class="baseline"
				x1="0"
				y1={height - 0.5}
				x2={CHART_W}
				y2={height - 0.5}
				stroke-width="1"
				vector-effect="non-scaling-stroke"
			/>
		</svg>
		{#if hasData}
			<span class="max-rate">{formatBitRate(scaleMax / 8)}</span>
		{/if}
	</div>
	<div class="foot">
		<span class="t-start">{hasData ? (startLabel ?? '') : ''}</span>
		<span class="chart-legend">
			<span class="rx"><i class="dot"></i>{m.ui_traffic_chart_legend_rx({ rate: fmtRate(currentRx) })}</span>
			<span class="tx"><i class="dot"></i>{m.ui_traffic_chart_legend_tx({ rate: fmtRate(currentTx) })}</span>
		</span>
		<span class="t-end">{hasData ? (endLabel ?? '') : ''}</span>
	</div>
</div>

<style>
	.traffic-chart {
		--tc-frame: rgba(0, 0, 0, 0.25);
		--tc-axis: rgba(0, 0, 0, 0.5);
		--tc-label: var(--color-text-muted);
		--tc-rx: rgb(55, 157, 216);
		--tc-tx: rgb(30, 112, 73);
		display: flex;
		flex-direction: column;
		gap: 2px;
		padding: 4px;
		border-radius: var(--radius-sm);
		transition: background 0.15s;
	}

	:global([data-theme='dark']) .traffic-chart {
		--tc-frame: rgba(255, 255, 255, 0.3);
		--tc-axis: rgba(255, 255, 255, 0.6);
		--tc-rx: rgb(96, 180, 235);
		--tc-tx: rgb(70, 170, 120);
	}

	.traffic-chart.clickable {
		cursor: pointer;
	}

	.traffic-chart.clickable:hover {
		background: rgba(96, 165, 250, 0.06);
	}

	.plot {
		position: relative;
	}

	.chart-svg {
		display: block;
		width: 100%;
		height: auto;
	}

	.frame {
		stroke: var(--tc-frame);
	}

	.baseline {
		stroke: var(--tc-axis);
	}

	.max-rate {
		position: absolute;
		top: 1px;
		right: 4px;
		font-size: 0.6875rem;
		line-height: 1;
		color: var(--tc-label);
		font-variant-numeric: tabular-nums;
	}

	.foot {
		display: grid;
		grid-template-columns: 1fr auto 1fr;
		align-items: baseline;
		gap: 8px;
		font-size: 0.6875rem;
		color: var(--tc-label);
		font-variant-numeric: tabular-nums;
	}

	.t-end {
		text-align: right;
	}

	.chart-legend {
		display: flex;
		flex-wrap: wrap;
		justify-content: center;
		gap: 4px 12px;
	}

	.dot {
		display: inline-block;
		width: 6px;
		height: 6px;
		margin-right: 4px;
		border-radius: 50%;
		vertical-align: baseline;
	}

	.rx .dot {
		background: var(--tc-rx);
	}

	.tx .dot {
		background: var(--tc-tx);
	}
</style>
