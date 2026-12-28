<!-- Жёлтая плашка: что не так и что с этим делать. -->
<script lang="ts">
	let { title, text }: { title: string; text: string } = $props();
</script>

<div class="kv-warn">
	{title}
	<span>{text}</span>
</div>

<style>
	div {
		margin-top: 14px;
		padding: 12px 14px;
		border-radius: var(--radius-sm);
		font-size: 14px;
	}

	span {
		display: block;
		margin-top: 2px;
		color: var(--color-text-secondary);
	}
</style>
