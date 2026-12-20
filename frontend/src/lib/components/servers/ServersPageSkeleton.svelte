<script lang="ts">
	// Скелет страниц «Серверов»: раздел (заголовок, описание) и таблица из count строк.
	interface Props {
		count?: number;
	}
	let { count = 2 }: Props = $props();
</script>

<div class="kv-section" aria-hidden="true">
	<div class="skeleton" style="height: 1rem; width: 30%"></div>
	<div class="skeleton" style="height: 0.75rem; width: 55%; margin: 8px 0 12px"></div>
	<div class="rows">
		{#each Array.from({ length: count }) as _, i (i)}
			<div class="skeleton" style="height: 2.5rem; width: 100%"></div>
		{/each}
	</div>
</div>

<style>
	.rows {
		display: flex;
		flex-direction: column;
		gap: 6px;
	}
</style>
