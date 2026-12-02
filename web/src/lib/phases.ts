// What the running turn is busy with, as the service reports it.

const LABELS: Record<string, string> = {
  generating: 'thinking',
  tools: 'running tools',
  compacting: 'compacting',
};

export function phaseLabel(phase?: string | null): string {
  return (phase && LABELS[phase]) || phase || 'working';
}
