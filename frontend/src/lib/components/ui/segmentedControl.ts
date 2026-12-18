export type SegmentedOption<V extends string = string> = {
	value: V;
	label: string;
	disabled?: boolean;
};
