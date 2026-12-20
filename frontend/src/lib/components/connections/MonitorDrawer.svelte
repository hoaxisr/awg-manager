<script lang="ts">
	import { onMount, tick, type Snippet } from 'svelte';
	import { SideDrawer } from '$lib/components/ui';
	let {
		title,
		onclose,
		locked = false,
		children,
	}: { title: string; onclose: () => void; locked?: boolean; children: Snippet } = $props();
	let body: HTMLDivElement;
	onMount(() => {
		const before = document.activeElement,
			old = document.body.style.overflow;
		const dialog = body.closest<HTMLElement>('[role=dialog]');
		document.body.style.overflow = 'hidden';
		dialog?.querySelector('button')?.focus();
		function trap(e: KeyboardEvent) {
			if (locked || e.key !== 'Tab' || !dialog) return;
			const items = Array.from(
				dialog.querySelectorAll<HTMLElement>('button,a[href],input,select,textarea,summary,[tabindex="0"]'),
			).filter(
				(el) =>
					el.getClientRects().length && !el.matches(':disabled,[tabindex="-1"]') && !el.closest('[inert],[hidden]'),
			);
			if (!items.length) return;
			const first = items[0],
				last = items[items.length - 1];
			if (!dialog.contains(document.activeElement) || document.activeElement === (e.shiftKey ? first : last)) {
				e.preventDefault();
				(e.shiftKey ? last : first).focus();
			}
		}
		document.addEventListener('keydown', trap);
		return () => {
			document.body.style.overflow = old;
			document.removeEventListener('keydown', trap);
			void tick().then(() => {
				if (before instanceof HTMLElement && before.isConnected) before.focus({ preventScroll: true });
				else
					document.querySelector<HTMLElement>('.cm .open-flow,.cm input[type=search]')?.focus({ preventScroll: true });
			});
		};
	});
</script>

<SideDrawer
	open
	{title}
	width={440}
	onClose={() => {
		if (!locked) onclose();
	}}><div bind:this={body}>{@render children()}</div></SideDrawer
>
