<!-- Название правила над его условиями в списках правил. -->
<script lang="ts">
	let { label }: { label?: string } = $props();
</script>

{#if label}<span>{label}</span>{/if}

<style>
	span {
		display: block;
		width: 100%;
		font-family: var(--font-sans, inherit);
		font-size: 12.5px;
		font-weight: 600;
		line-height: 1.3;
		color: var(--text-primary);
		overflow-wrap: anywhere;
	}
</style>
