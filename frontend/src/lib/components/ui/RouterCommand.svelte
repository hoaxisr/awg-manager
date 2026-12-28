<!-- Команда для консоли роутера: нажатие выделяет её целиком. -->
<script lang="ts">
	let { command }: { command: string } = $props();
</script>

<code>{command}</code>

<style>
	code {
		display: block;
		margin-top: 6px;
		font-size: 13px;
		overflow-wrap: anywhere;
		user-select: all;
	}
</style>
