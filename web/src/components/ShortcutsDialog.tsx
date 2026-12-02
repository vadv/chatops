import { Modal } from './ui/Dialog';

const mac = /Mac|iPhone|iPad/.test(navigator.platform);
const mod = mac ? '⌘' : 'Ctrl';

const ROWS: ReadonlyArray<readonly [string, string]> = [
  [`${mod} K`, 'Jump to a thread, a chat or a command'],
  ['Enter', 'Send the message'],
  [`${mod} ⇧ M`, 'Switch this chat between plan and act'],
  ['⇧ Enter', 'New line'],
  ['Esc', 'Stop the running turn · close a dialog'],
  ['/', 'Focus the sidebar filter'],
  [`${mod} \``, 'Show or hide the terminals'],
  ['?', 'This sheet'],
];

export function ShortcutsDialog({ open, onClose }: { open: boolean; onClose: () => void }) {
  return (
    <Modal open={open} title="Keyboard" onClose={onClose}>
      <table className="shortcuts">
        <tbody>
          {ROWS.map(([key, what]) => (
            <tr key={key}>
              <td>
                <kbd>{key}</kbd>
              </td>
              <td>{what}</td>
            </tr>
          ))}
        </tbody>
      </table>
    </Modal>
  );
}
