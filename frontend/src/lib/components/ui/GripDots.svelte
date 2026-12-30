<!-- Шесть точек ручки перетаскивания: размер и шаг — как у роутера. -->
<svg width="10" height="16" viewBox="0 0 10 16" fill="currentColor" aria-hidden="true">
	{#each [2, 8, 14] as y (y)}<circle cx="2" cy={y} r="2" /><circle cx="8" cy={y} r="2" />{/each}
</svg>
