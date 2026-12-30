package local.beck.iptv;

import java.net.*;
import java.io.*;
import java.util.concurrent.*;
import com.sun.net.httpserver.HttpServer;

// SystemClock in diagnostics.sh is fixed at 1000 ms.
final class RecoveryDownloadTest {
    private static void require(boolean ok) { if (!ok) throw new AssertionError(); }

    private static class Connection extends HttpURLConnection {
        final CountDownLatch disconnected = new CountDownLatch(1);
        Connection() throws Exception { super(new URL("http://127.0.0.1/")); }
        public void connect() {}
        public void disconnect() { disconnected.countDown(); }
        public boolean usingProxy() { return false; }
    }

    static void run() throws Exception {
        HttpServer server = HttpServer.create(new InetSocketAddress("127.0.0.1", 0), 0);
        server.createContext("/", req -> {
            try { Thread.sleep(1500); }
            catch (InterruptedException e) { Thread.currentThread().interrupt(); }
            finally { req.close(); }
        });
        server.start();
        try {
            DownloadSession parent = new DownloadSession();
            DownloadSession rescue = new DownloadSession(1250);
            Connection inFlight = new Connection();
            parent.run(() -> {
                rescue.run(() -> {
                    try {
                        require(DownloadSession.timeout(12000) == 250);
                        DownloadSession.begin(inFlight);
                        rescue.cancel();
                        require(inFlight.disconnected.await(1, TimeUnit.SECONDS));
                        DownloadSession.check();
                        throw new AssertionError("late publication");
                    } catch (InterruptedIOException expected) {
                        require(rescue.isCancelled());
                    } catch (Exception error) { throw new AssertionError(error); }
                });
                try { require(DownloadSession.timeout(12000) == 12000); }
                catch (Exception error) { throw new AssertionError(error); }
            });
            require(!parent.isCancelled());
            new DownloadSession(999).run(() -> { throw new AssertionError("expired task ran"); });
            new DownloadSession(1250).run(() -> {
                long start = System.nanoTime();
                try {
                    LiveSources.fetch("http://127.0.0.1:" + server.getAddress().getPort() + "/", null, null);
                    throw new AssertionError("slow response admitted");
                } catch (SocketTimeoutException expected) {
                    long elapsed = (System.nanoTime() - start) / 1_000_000;
                    require(elapsed < 1200);
                    System.out.println("PASS recovery deadline, disconnect, parent isolation, slow subscription elapsedMS=" + elapsed);
                } catch (Exception error) { throw new AssertionError(error); }
            });
        } finally {
            Core.ASYNC.shutdownNow();
            server.stop(0);
        }
    }
}
