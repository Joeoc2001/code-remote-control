use anyhow::bail;
use bollard::models::HealthConfig;
use crc_protocol::{DockerConfig, GpuHealth};

const GPU_CHECK_PATH: &str = "/opt/crc/check-gpu.sh";
const NVIDIA_GPU_DEVICE_PREFIX: &str = "nvidia.com/gpu=";
const NANOSECONDS_PER_SECOND: i64 = 1_000_000_000;

pub fn build_gpu_healthcheck(docker_config: Option<&DockerConfig>) -> Option<HealthConfig> {
    docker_config?.cdi_devices.as_ref()?.iter().any(|device| device.starts_with(NVIDIA_GPU_DEVICE_PREFIX)).then(|| {
        HealthConfig {
            test: Some(vec!["CMD".into(), GPU_CHECK_PATH.into()]),
            start_period: Some(5 * NANOSECONDS_PER_SECOND),
            start_interval: Some(2 * NANOSECONDS_PER_SECOND),
            interval: Some(60 * NANOSECONDS_PER_SECOND),
            timeout: Some(30 * NANOSECONDS_PER_SECOND),
            retries: Some(1),
        }
    })
}

pub fn gpu_health(container_status: &str, docker_health: Option<&str>) -> anyhow::Result<GpuHealth> {
    match docker_health {
        None | Some("none") => Ok(GpuHealth::None),
        Some(_) if container_status != "running" => Ok(GpuHealth::Unknown),
        Some("starting") => Ok(GpuHealth::Unknown),
        Some("healthy") => Ok(GpuHealth::Healthy),
        Some("unhealthy") => Ok(GpuHealth::Unhealthy),
        Some(unexpected) => bail!("Docker reported an unexpected health status '{unexpected}'"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn probe(devices: &[&str]) -> Option<Vec<String>> {
        let config = DockerConfig {
            cdi_devices: Some(devices.iter().map(|device| device.to_string()).collect()),
            ..DockerConfig::default()
        };
        build_gpu_healthcheck(Some(&config)).map(|healthcheck| healthcheck.test.unwrap())
    }

    #[test]
    fn probes_every_container_that_is_given_an_nvidia_gpu() {
        for device in ["nvidia.com/gpu=all", "nvidia.com/gpu=0"] {
            assert_eq!(probe(&[device]).unwrap(), ["CMD", GPU_CHECK_PATH]);
        }
    }

    #[test]
    fn leaves_containers_without_an_nvidia_gpu_unprobed() {
        assert_eq!(build_gpu_healthcheck(None), None);
        assert_eq!(build_gpu_healthcheck(Some(&DockerConfig::default())), None);
        assert_eq!(probe(&["amd.com/gpu=all", "example.com/nvidia.com-gpu=0"]), None);
    }

    #[test]
    fn translates_dockers_health_status_of_a_running_container() {
        assert_eq!(gpu_health("running", Some("starting")).unwrap(), GpuHealth::Unknown);
        assert_eq!(gpu_health("running", Some("healthy")).unwrap(), GpuHealth::Healthy);
        assert_eq!(gpu_health("running", Some("unhealthy")).unwrap(), GpuHealth::Unhealthy);
    }

    #[test]
    fn reports_no_gpu_for_a_container_without_a_healthcheck_running_or_not() {
        for status in ["running", "exited"] {
            assert_eq!(gpu_health(status, None).unwrap(), GpuHealth::None);
            assert_eq!(gpu_health(status, Some("none")).unwrap(), GpuHealth::None);
        }
    }

    #[test]
    fn does_not_blame_the_gpu_for_a_stopped_container_which_docker_marks_unhealthy() {
        assert_eq!(gpu_health("exited", Some("unhealthy")).unwrap(), GpuHealth::Unknown);
    }

    #[test]
    fn rejects_a_status_docker_does_not_define() {
        let error = gpu_health("running", Some("sleepy")).unwrap_err().to_string();
        assert_eq!(error, "Docker reported an unexpected health status 'sleepy'");
    }
}
