import { Component, lazy, type ComponentProps, type ComponentType, type ErrorInfo, type LazyExoticComponent, type ReactNode } from 'react';

/*
 * One throwing render (or a lazy chunk that failed to load) unmounts the
 * whole React tree, which blanks the window. A boundary keeps the failure to
 * its own part of the app: the root, each major view and each pane get one,
 * with Retry (render that part again) and Reload (the whole window).
 */

interface Props {
  /** What failed, as the user knows it: "Sidebar", "Plan view", a pane title. */
  name: string;
  children: ReactNode;
  /** Runs before Retry renders the children again, e.g. to forget a failed lazy import. */
  onRetry?: () => void;
  /** Smaller fallback for tiles and panels. */
  compact?: boolean;
}

interface State {
  error: unknown;
}

export class ErrorBoundary extends Component<Props, State> {
  state: State = { error: null };

  static getDerivedStateFromError(error: unknown): State {
    return { error: error ?? new Error('Unknown error') };
  }

  componentDidCatch(error: unknown, info: ErrorInfo): void {
    console.error(`${this.props.name} failed to render`, error, info.componentStack);
  }

  private readonly retry = () => {
    this.props.onRetry?.();
    this.setState({ error: null });
  };

  render(): ReactNode {
    const { error } = this.state;
    if (!error) return this.props.children;
    const message = error instanceof Error ? error.message : String(error);
    return (
      <div className={'error-boundary' + (this.props.compact ? ' compact' : '')} role="alert">
        <b>{this.props.name} failed to render</b>
        <span className="error-boundary-message">{message}</span>
        <span className="error-boundary-actions">
          <button type="button" className="btn sm" onClick={this.retry}>Retry</button>
          <button type="button" className="btn sm" onClick={() => window.location.reload()}>Reload window</button>
        </span>
      </div>
    );
  }
}

/**
 * React.lazy that can try again: React keeps a rejected import for good, so
 * `retry` swaps in a fresh lazy component (and import) for the next render.
 */
// oxlint-disable-next-line no-explicit-any
export function retryableLazy<T extends ComponentType<any>>(load: () => Promise<{ default: T }>): {
  Component: (props: ComponentProps<T>) => ReactNode;
  retry: () => void;
} {
  let current: LazyExoticComponent<T> = lazy(load);
  const Component = (props: ComponentProps<T>) => {
    const Current = current as unknown as ComponentType<ComponentProps<T>>;
    return <Current {...props} />;
  };
  return { Component, retry: () => { current = lazy(load); } };
}
