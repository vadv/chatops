// Reading one secret out to the clipboard: the rail's one-liner, and the only thing it does with
// a value. Showing it on screen is the dialog's job, because a value on screen is a value in a
// screenshot.

import { api, messageOf } from './api';
import { copyText } from './clipboard';
import { toast } from './toasts';

/** Put a chat secret on the clipboard without ever rendering it. */
export async function copySecret(chat: string, name: string): Promise<void> {
  try {
    const { value } = await api.revealSecret(chat, name);
    if (value === null) {
      toast(`${name} has no value to copy`, 'error');
      return;
    }
    await copyText(value);
    toast(`${name} copied`, 'ok');
  } catch (err) {
    toast(messageOf(err), 'error');
  }
}
