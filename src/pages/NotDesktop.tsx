/** Shown when the interface is opened in a web browser instead of the desktop app. */
export default function NotDesktop() {
  return (
    <main className="fullscreen">
      <div className="fullscreen-card">
        <h1>EvrLight Desktop runs as a desktop application</h1>
        <p className="prose">
          This page is the application's interface. On its own, in a web browser, it has nothing to connect to and
          cannot show or do anything. Close this tab and start EvrLight Desktop from your computer instead.
        </p>
      </div>
    </main>
  );
}
