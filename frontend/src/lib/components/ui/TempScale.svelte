<!-- Шкала температуры с меткой. Значение за краем прижимается к краю; само число пишет вызывающий:
     цвет — не единственный носитель. Пороги свои — у прошивки их не нашли. -->
<script lang="ts" module>
	/** °C: края шкалы, конец зелёного, жёлтая середина, сплошной красный; с `hot` число красное. */
	export const TEMP = { min: 30, max: 110, green: 66, yellow: 82, red: 98, hot: 90 } as const;

	const at = (c: number) => Math.min(100, Math.max(0, ((c - TEMP.min) / (TEMP.max - TEMP.min)) * 100));
	const GRADIENT = `linear-gradient(90deg, var(--ndwu-color-green-50) 0 ${at(TEMP.green)}%, var(--ndwu-color-yellow-30) ${at(TEMP.yellow)}%, var(--ndwu-color-red-50) ${at(TEMP.red)}%)`;
</script>

<script lang="ts">
	let { value, label, text }: { value: number; label: string; text: string } = $props();
</script>

<span
	class="scale"
	role="meter"
	aria-label={label}
	aria-valuemin={TEMP.min}
	aria-valuemax={TEMP.max}
	aria-valuenow={Math.min(TEMP.max, Math.max(TEMP.min, value))}
	aria-valuetext={text}
	style:background={GRADIENT}
>
	<i style:left="{at(value)}%"></i>
</span>

<style>
	.scale {
		position: relative;
		display: block;
		height: 6px;
		border-radius: 1px;
	}

	i {
		position: absolute;
		top: 50%;
		width: 10px;
		height: 20px;
		transform: translate(-50%, -50%);
		border: 2px solid var(--color-bg-secondary);
		border-radius: 1px;
		background: var(--color-text-primary);
		box-sizing: border-box;
	}
</style>
