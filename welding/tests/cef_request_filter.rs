#[cfg(any(
    target_os = "macos",
    all(windows, not(any(feature = "wgpu-29", feature = "wgpu-30")))
))]
fn main() {}

#[cfg(not(any(
    target_os = "macos",
    all(windows, not(any(feature = "wgpu-29", feature = "wgpu-30")))
)))]
fn main() {
    hosted::main();
}

#[cfg(not(any(
    target_os = "macos",
    all(windows, not(any(feature = "wgpu-29", feature = "wgpu-30")))
)))]
mod hosted {
    use std::collections::BTreeSet;
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use welding::{
        CefRuntime, CefRuntimeConfig, CefSandboxMode, CefSurfaceConfig, CefSurfaceEvent,
        CefSurfaceProducer, FrameTransfer, NavigationEvent, PageRequest, RequestDecision,
        RequestFilter, RequestKind, WebRequestId,
    };

    const PATIENCE: Duration = Duration::from_secs(20);

    const PAGE: &str = r#"<!doctype html><meta charset=utf-8><title>Page</title>
<script>
const seen = [];
const note = what => seen.push(what);
const answers = (name, address) =>
  fetch(address).then(answer => note(name + ' ' + answer.status), () => note(name + ' failed'));
addEventListener('message', event => note(event.data));
</script>
<link rel=stylesheet href="/ads/style.css" onload="note('style')">
<script src="/ads/script.js"></script>
<img src="/ads/picture.png" onload="note('picture')">
<img src="/kept.png" onload="note('kept')">
<img src="/hop.png" onload="note('hop')">
<iframe src="http://localhost:PORT/frame"></iframe>
<iframe src="http://localhost:PORT/ads/frame"></iframe>
<script>
answers('data', '/ads/data');
answers('shared data', 'http://localhost:PORT/data?from=elsewhere');
new Worker('/worker.js').onmessage = event => note('worker ' + event.data);
new SharedWorker('/shared.js').port.onmessage = event => note('shared worker ' + event.data);
navigator.serviceWorker.addEventListener('message', event => note('service worker ' + event.data));
navigator.serviceWorker.register('/service.js');
navigator.sendBeacon('/ads/beacon', 'x');
new WebSocket('ws://127.0.0.1:PORT/ads/socket');
</script>"#;

    const FRAME: &str = r#"<!doctype html><script>parent.postMessage('frame', '*')</script>
<img src="/ads/in-frame.png" onload="parent.postMessage('frame picture', '*')">"#;

    const WORKER: &str = "fetch('/ads/from-worker')\
        .then(answer => postMessage(answer.status), () => postMessage('failed'))";

    const SHARED: &str = "onconnect = event => fetch('/ads/from-shared-worker')\
        .then(answer => answer.status, () => 'failed')\
        .then(answer => event.ports[0].postMessage(answer))";

    const SERVICE: &str = "oninstall = event => event.waitUntil(fetch('/ads/from-service-worker')\
        .then(answer => answer.status, () => 'failed').then(async answer => {\
        for (const page of await clients.matchAll({ includeUncontrolled: true }))\
        page.postMessage(answer) }))";

    const PICTURE: &[u8] = &[
        0x47, 0x49, 0x46, 0x38, 0x39, 0x61, 1, 0, 1, 0, 0x80, 0, 0, 0, 0, 0, 0xff, 0xff, 0xff,
        0x21, 0xf9, 4, 1, 0, 0, 0, 0, 0x2c, 0, 0, 0, 0, 1, 0, 1, 0, 0, 2, 2, 0x44, 1, 0, 0x3b,
    ];

    struct Site {
        port: u16,
        served: Arc<Mutex<BTreeSet<String>>>,
    }

    impl Site {
        fn open() -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let port = listener.local_addr().unwrap().port();
            let served = Arc::new(Mutex::new(BTreeSet::new()));
            let log = served.clone();
            std::thread::spawn(move || {
                for stream in listener.incoming().flatten() {
                    let log = log.clone();
                    std::thread::spawn(move || answer(stream, port, &log));
                }
            });
            Self { port, served }
        }

        fn page(&self, path: &str) -> String {
            format!("http://127.0.0.1:{}{path}", self.port)
        }

        fn serves(&self, wanted: &[&str], browser: &mut Browser) {
            let deadline = Instant::now() + PATIENCE;
            let ads = || {
                let served = self.served.lock().unwrap();
                let ads = served.iter().filter(|path| path.contains("/ads/"));
                ads.cloned().collect::<Vec<_>>()
            };
            while ads().len() < wanted.len() && Instant::now() < deadline {
                browser.turn();
            }
            assert_eq!(ads(), wanted);
            self.served.lock().unwrap().clear();
        }
    }

    fn answer(mut stream: TcpStream, port: u16, log: &Mutex<BTreeSet<String>>) -> Option<()> {
        let mut head = Vec::new();
        let mut byte = [0u8; 1];
        while !head.ends_with(b"\r\n\r\n") {
            stream.read_exact(&mut byte).ok()?;
            head.push(byte[0]);
        }
        let head = String::from_utf8_lossy(&head);
        let path = head.split(' ').nth(1)?.to_owned();
        log.lock().unwrap().insert(path.clone());
        let place = |text: &str| text.replace("PORT", &port.to_string()).into_bytes();
        let script = "text/javascript";
        let (status, kind, body) = match path.split('?').next()? {
            "/hop.png" => (
                "302 Found\r\nLocation: /ads/hopped.png",
                "text/plain",
                vec![],
            ),
            "/moved" => ("302 Found\r\nLocation: /ads/page", "text/plain", vec![]),
            "/page" | "/ads/page" => ("200 OK", "text/html", place(PAGE)),
            "/frame" => ("200 OK", "text/html", place(FRAME)),
            "/ads/frame" => {
                let body = "<script>parent.postMessage('ad frame', '*')</script>";
                ("200 OK", "text/html", place(body))
            },
            "/worker.js" => ("200 OK", script, place(WORKER)),
            "/shared.js" => ("200 OK", script, place(SHARED)),
            "/service.js" => ("200 OK", script, place(SERVICE)),
            "/ads/script.js" => ("200 OK", script, place("note('script')")),
            "/ads/style.css" => ("200 OK", "text/css", vec![]),
            path if path.ends_with(".png") => ("200 OK", "image/gif", PICTURE.to_vec()),
            _ => ("200 OK", "text/plain", b"plain".to_vec()),
        };
        let head = format!(
            "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\n\
             Access-Control-Allow-Origin: *\r\nCache-Control: no-store\r\n\
             Connection: close\r\n\r\n",
            body.len()
        );
        stream.write_all(head.as_bytes()).ok()?;
        stream.write_all(&body).ok()
    }

    struct Browser {
        view: Box<dyn CefSurfaceProducer>,
        runtime: CefRuntime,
        questions: u64,
        failed: Vec<String>,
    }

    impl Browser {
        fn turn(&mut self) -> Option<CefSurfaceEvent> {
            self.runtime.do_message_loop_work();
            std::thread::sleep(Duration::from_millis(2));
            let event = self.view.poll_web_surface_event()?;
            if let CefSurfaceEvent::Navigation(NavigationEvent::LoadError { url, .. }) = &event {
                self.failed.push(url.clone());
            }
            Some(event)
        }

        fn answer(&mut self, script: &str) -> String {
            self.questions += 1;
            let id = WebRequestId::new(self.questions);
            if let Err(error) = self.view.request_script_result(id, script) {
                self.turn();
                return error.to_string();
            }
            let deadline = Instant::now() + Duration::from_secs(2);
            while Instant::now() < deadline {
                match self.turn() {
                    Some(CefSurfaceEvent::ScriptCompleted { id: done, result }) if done == id => {
                        return result.unwrap_or_else(|error| error);
                    },
                    _ => {},
                }
            }
            "no answer".into()
        }

        fn settles_on(&mut self, script: &str, wanted: &str) {
            let wanted = format!("\"{wanted}\"");
            let deadline = Instant::now() + PATIENCE;
            let mut last = String::new();
            while last != wanted && Instant::now() < deadline {
                last = self.answer(script);
            }
            assert_eq!(last, wanted);
        }
    }

    const EVERYTHING: &str = "ad frame,data 200,frame,frame picture,hop,kept,picture,script,\
                              shared data 200,shared worker 200,style,worker 200";

    #[cfg(target_os = "linux")]
    fn open(runtime: &CefRuntime, surface: CefSurfaceConfig) -> Box<dyn CefSurfaceProducer> {
        use welding::linux_cef::{LinuxCefConfig, LinuxCefProducer, LinuxFrameOptions};
        let options = LinuxFrameOptions {
            transfer: FrameTransfer::CpuOnly,
            ..Default::default()
        };
        let config = LinuxCefConfig { surface };
        Box::new(LinuxCefProducer::new_with_frame_options(runtime, config, options).unwrap())
    }

    #[cfg(windows)]
    fn open(runtime: &CefRuntime, surface: CefSurfaceConfig) -> Box<dyn CefSurfaceProducer> {
        use welding::windows_cef::{WindowsCefConfig, WindowsCefProducer};
        use welding::{HostWgpuContext, wgpu};
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends: wgpu::Backends::DX12,
            flags: wgpu::InstanceFlags::default(),
            memory_budget_thresholds: wgpu::MemoryBudgetThresholds::default(),
            backend_options: wgpu::BackendOptions::default(),
            display: None,
        });
        let adapter = pollster::block_on(instance.request_adapter(&Default::default())).unwrap();
        let (device, queue) =
            pollster::block_on(adapter.request_device(&Default::default())).unwrap();
        let host = HostWgpuContext::new(device, queue);
        let config = WindowsCefConfig { surface };
        let transfer = FrameTransfer::CpuOnly;
        Box::new(WindowsCefProducer::new_with_transfer(runtime, config, &host, transfer).unwrap())
    }

    pub fn main() {
        let cef = cef::sys::get_cef_dir().expect("CEF is not beside the test; set CEF_PATH");
        let sandbox = CefSandboxMode::UnsandboxedTrustedContent;
        let child = CefRuntime::execute_process_from(cef.as_ref(), sandbox).unwrap();
        if let Some(code) = child {
            std::process::exit(code);
        }
        if !std::env::args().any(|argument| argument == "--ignored") {
            println!("test every_request_is_put_to_the_host ... ignored, starts CEF");
            return;
        }
        let folder = std::env::temp_dir().join(format!("welding-filter-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let mut config = CefRuntimeConfig::new(&cef, sandbox);
        config.cache_path = Some(folder.clone());
        config.command_line_switches = vec![("disable-gpu".into(), None)];
        if cfg!(target_os = "linux") {
            let headless = ("ozone-platform".into(), Some("headless".into()));
            config.command_line_switches.push(headless);
        }
        let runtime = CefRuntime::initialize(config).unwrap();
        let site = Site::open();
        let asked: Arc<Mutex<Vec<PageRequest>>> = Default::default();
        let stopping = Arc::new(AtomicBool::new(true));
        let (log, stops) = (asked.clone(), stopping.clone());
        let filter = RequestFilter::new(move |request| {
            log.lock().unwrap().push(request.clone());
            match request.url.split_once("?from=") {
                Some((clean, _)) => RequestDecision::Redirect(clean.to_owned()),
                None if !stops.load(Ordering::Relaxed) => RequestDecision::Allow,
                None if request.url.contains("/ads/") => RequestDecision::Block,
                None => RequestDecision::Allow,
            }
        });
        let take = || std::mem::take(&mut *asked.lock().unwrap());
        let surface = CefSurfaceConfig {
            initial_url: site.page("/page?from=elsewhere"),
            request_filter: Some(filter),
            ..Default::default()
        };
        let mut browser = Browser {
            view: open(&runtime, surface),
            runtime,
            questions: 0,
            failed: Vec::new(),
        };
        let place = "location.pathname + location.search";
        let notes = "seen.sort().join(',')";

        browser.settles_on(place, "/page");
        let stopped = "data failed,frame,kept,service worker failed,shared data 200,\
                       shared worker failed,worker failed";
        browser.settles_on(notes, stopped);
        site.serves(&["/ads/socket"], &mut browser);
        let first = take();
        for (address, kind, page) in [
            ("/page?from=elsewhere", RequestKind::Page, None),
            ("/page", RequestKind::Page, None),
            ("/ads/style.css", RequestKind::Style, Some("/page")),
            ("/ads/script.js", RequestKind::Script, Some("/page")),
            ("/ads/picture.png", RequestKind::Image, Some("/page")),
            ("/ads/hopped.png", RequestKind::Image, Some("/page")),
            ("/ads/data", RequestKind::Data, Some("/page")),
            ("/data", RequestKind::Data, Some("/page")),
            ("/ads/beacon", RequestKind::Ping, Some("/page")),
            ("/ads/from-worker", RequestKind::Data, Some("/page")),
            ("/ads/from-shared-worker", RequestKind::Data, None),
            ("/ads/from-service-worker", RequestKind::Data, None),
            ("/frame", RequestKind::Frame, Some("/page")),
            ("/ads/frame", RequestKind::Frame, Some("/page")),
            ("/ads/in-frame.png", RequestKind::Image, Some("/page")),
        ] {
            let request = first.iter().find(|request| request.url.ends_with(address));
            let request = request.unwrap_or_else(|| panic!("{address} was not put to the host"));
            let page = page.map(|page| site.page(page));
            assert_eq!((request.kind, &request.page), (kind, &page), "{address}");
        }
        let by = |end: &str| {
            first
                .iter()
                .find(|request| request.url.ends_with(end))
                .unwrap()
        };
        let elsewhere = format!("http://localhost:{}", site.port);
        assert_eq!(by("in-frame.png").asker.as_ref(), Some(&elsewhere));
        assert_eq!(by("from-shared-worker").asker, Some(site.page("")));

        browser.view.load_url(&site.page("/moved")).unwrap();
        let deadline = Instant::now() + PATIENCE;
        while browser.failed.is_empty() && Instant::now() < deadline {
            browser.turn();
        }
        assert_eq!(browser.failed, [site.page("/ads/page")]);
        browser.settles_on(place, "/page");
        let mut hops = take();
        hops.retain(|request| request.kind == RequestKind::Page);
        let hops: Vec<_> = hops.into_iter().map(|request| request.url).collect();
        assert_eq!(hops, [site.page("/moved"), site.page("/ads/page")]);
        site.serves(&[], &mut browser);

        stopping.store(false, Ordering::Relaxed);
        browser.view.load_url(&site.page("/ads/page")).unwrap();
        browser.settles_on(place, "/ads/page");
        browser.settles_on(notes, EVERYTHING);
        let every_ad = [
            "/ads/beacon",
            "/ads/data",
            "/ads/frame",
            "/ads/from-shared-worker",
            "/ads/from-worker",
            "/ads/hopped.png",
            "/ads/in-frame.png",
            "/ads/page",
            "/ads/picture.png",
            "/ads/script.js",
            "/ads/socket",
            "/ads/style.css",
        ];
        site.serves(&every_ad, &mut browser);

        browser.view.close().unwrap();
        let deadline = Instant::now() + PATIENCE;
        while !browser.view.is_closed() && Instant::now() < deadline {
            browser.turn();
        }
        let _ = std::fs::remove_dir_all(folder);
        println!("test every_request_is_put_to_the_host ... ok");
    }
}
