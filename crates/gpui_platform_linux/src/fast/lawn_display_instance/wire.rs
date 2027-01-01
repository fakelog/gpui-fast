//! Generated from the existing Lawn compositor v1 advisory interface.
//! XML source: os-medusa/lawn-compositor b9714f36, protocols/lawn-display-instance-v1.xml
//! (BSD-3-Clause, notice retained in the XML).

pub mod __interfaces {
    wayland_scanner::generate_interfaces!(
        "src/fast/lawn_display_instance/lawn-display-instance-v1.xml"
    );
}
use self::__interfaces::LAWN_DISPLAY_INSTANCE_V1_INTERFACE;
use wayland_client;
wayland_scanner::generate_client_code!(
    "src/fast/lawn_display_instance/lawn-display-instance-v1.xml"
);
