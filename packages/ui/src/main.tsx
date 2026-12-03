import { StrictMode } from 'react';
import { createRoot } from 'react-dom/client';
import { App } from './App';
import { ErrorBoundary } from './ErrorBoundary';
import { RemoteGate } from './RemoteGate';
import { registerServiceWorker } from './pwa';

registerServiceWorker();

createRoot(document.getElementById('root')!).render(
  <StrictMode>
    <ErrorBoundary name="Sambl">
      <RemoteGate>
        <App />
      </RemoteGate>
    </ErrorBoundary>
  </StrictMode>,
);
