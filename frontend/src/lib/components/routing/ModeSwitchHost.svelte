<!--
  Page-level host for the unified routing-mode switch. Mounted UNCONDITIONALLY on
  /routing (outside the {#if activeTab} chain) so the confirm + progress modals
  survive tab navigation while a switch is in flight. Both tab toggles drive it
  via the `modeSwitch` store; live progress comes from `fakeipTransition`.
-->
<script lang="ts">
	import ConfirmSwitch from '$lib/components/fakeip/ConfirmSwitch.svelte';
	import SwitchProgress from '$lib/components/fakeip/SwitchProgress.svelte';
	import { modeSwitch } from '$lib/stores/modeSwitch';
	import { fakeipTransition } from '$lib/stores/fakeipTransition';
	import { singboxStatus } from '$lib/stores/singbox';
	import { singboxRouter } from '$lib/stores/singboxRouter';

	let closing = false;
	async function closeProgress() {
		if (closing || !$fakeipTransition?.done) return;
		closing = true;
		try {
			// A transition may finish between two polls. Refresh both the process
			// and the persisted mode before revealing the underlying page.
			await Promise.allSettled([singboxStatus.refetch(), singboxRouter.reloadSettings()]);
			modeSwitch.closeProgress();
		} finally {
			closing = false;
		}
	}
</script>

<ConfirmSwitch
	open={$modeSwitch.phase === 'confirming'}
	from={$modeSwitch.from}
	to={$modeSwitch.target}
	busy={false}
	onConfirm={() => modeSwitch.confirm()}
	onCancel={() => modeSwitch.cancel()}
/>

<SwitchProgress
	open={$modeSwitch.phase === 'running'}
	transitionState={$fakeipTransition}
	onClose={closeProgress}
/>
