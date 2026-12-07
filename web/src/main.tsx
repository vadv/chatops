import '@fontsource-variable/geist';
import '@fontsource-variable/geist/wght-italic.css';
import '@fontsource-variable/geist-mono';
import './styles/tokens.css';
import './styles/base.css';
import './styles/controls.css';
import './styles/shell.css';
import './styles/thread.css';
import './styles/content.css';
import './styles/pages.css';
import './styles/injections.css';
import './styles/hands.css';
import { StrictMode } from 'react';
import { createRoot } from 'react-dom/client';
import App from './App';
import { repairNotifications } from './lib/notifications';
import { startSidebar } from './lib/shell';
import { startTheme } from './lib/theme';

// Before the first paint, so the page never flashes the other scheme or the other sidebar.
startTheme();
startSidebar();

createRoot(document.getElementById('root')!).render(
  <StrictMode>
    <App />
  </StrictMode>,
);

// A browser subscribed under an earlier key of the service would otherwise stay silent, sure
// that it is enabled: the subscription is replaced once the page is open.
void repairNotifications();
