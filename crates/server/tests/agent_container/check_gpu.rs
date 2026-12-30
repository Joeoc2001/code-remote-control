use crate::support::{Finished, Sandbox, repo_path, run, write_stub};

const GPU_LISTING: &str = "GPU 0: NVIDIA GeForce RTX 3090 (UUID: GPU-00000000-0000-0000-0000-000000000000)";
const NVIDIA: (&str, &str) = ("NVIDIA GeForce RTX 3090", "DRIVER_ID_NVIDIA_PROPRIETARY");
const LLVMPIPE: (&str, &str) = ("llvmpipe (LLVM 22.1.2, 256 bits)", "DRIVER_ID_MESA_LLVMPIPE");

fn vulkan_summary(devices: &[(&str, &str)]) -> String {
    let devices = devices.iter().enumerate().map(|(index, (name, driver_id))| {
        format!("\nGPU{index}:\n\tdeviceName         = {name}\n\tdriverID           = {driver_id}")
    });
    format!("Devices:\n========{}", devices.collect::<String>())
}

struct Gpu(Sandbox);

impl Gpu {
    fn new() -> Self {
        Self(Sandbox::new())
    }

    fn command(self, name: &str, status: i32, output: &str) -> Self {
        self.command_after("", name, status, output)
    }

    fn command_after(self, prelude: &str, name: &str, status: i32, output: &str) -> Self {
        let body = format!("#!/bin/bash\n{prelude}\ncat <<'OUTPUT'\n{output}\nOUTPUT\nexit {status}\n");
        write_stub(self.0.root(), name, &body);
        self
    }

    fn check(&self, env: &[(&str, String)]) -> Finished {
        let path = ("PATH", format!("{}:/usr/bin:/bin", self.0.root().display()));
        run("bash", &[repo_path("docker/check-gpu.sh").to_str().unwrap()], &[&[path], env].concat(), "")
    }

    fn fails_with(&self, start: &str, end: &str) {
        let result = self.check(&[]);
        assert_eq!(result.status, 1, "{result:?}");
        let message = result.stderr.strip_prefix("GPU check failed: ").unwrap();
        assert!(message.starts_with(start), "{message}");
        assert!(message.contains(end), "{message}");
    }
}

#[test]
fn passes_and_names_the_gpu_when_both_nvml_and_vulkan_reach_it() {
    let gpu =
        Gpu::new().command("nvidia-smi", 0, GPU_LISTING).command("vulkaninfo", 0, &vulkan_summary(&[LLVMPIPE, NVIDIA]));

    let result = gpu.check(&[]);

    assert_eq!((result.status, result.stdout.trim(), result.stderr.as_str()), (0, GPU_LISTING, ""));
}

#[test]
fn fails_when_only_the_software_renderer_is_available() {
    let gpu = Gpu::new().command("nvidia-smi", 0, GPU_LISTING).command("vulkaninfo", 0, &vulkan_summary(&[LLVMPIPE]));

    let result = gpu.check(&[]);

    assert_eq!(result.status, 1);
    assert_eq!(
        result.stderr.trim(),
        "GPU check failed: Vulkan offers no NVIDIA device, only: llvmpipe (LLVM 22.1.2, 256 bits)"
    );
}

#[test]
fn fails_with_the_loaders_message_when_vulkan_has_no_driver_at_all() {
    Gpu::new()
        .command("nvidia-smi", 0, GPU_LISTING)
        .command("vulkaninfo", 1, "vkCreateInstance failed with ERROR_INCOMPATIBLE_DRIVER")
        .fails_with("Vulkan does not work: ", "ERROR_INCOMPATIBLE_DRIVER");
}

#[test]
fn fails_with_nvmls_message_when_the_driver_and_libraries_disagree() {
    Gpu::new()
        .command("nvidia-smi", 18, "Failed to initialize NVML: Driver/library version mismatch")
        .command("vulkaninfo", 0, &vulkan_summary(&[NVIDIA]))
        .fails_with("nvidia-smi does not work: ", "Driver/library version mismatch");
}

#[test]
fn fails_when_nvidia_smi_succeeds_without_listing_a_gpu() {
    Gpu::new()
        .command("nvidia-smi", 0, "No devices found.")
        .command("vulkaninfo", 0, &vulkan_summary(&[NVIDIA]))
        .fails_with("nvidia-smi lists no GPU: ", "No devices found.");
}

#[test]
fn ignores_the_containers_display_whose_x_server_may_not_be_running() {
    let gpu = Gpu::new().command("nvidia-smi", 0, GPU_LISTING).command_after(
        r#"[ -z "${DISPLAY+set}" ] || { echo "failed to connect to $DISPLAY"; exit 1; }"#,
        "vulkaninfo",
        0,
        &vulkan_summary(&[NVIDIA]),
    );

    gpu.check(&[("DISPLAY", ":99".into())]).succeeded();
}
