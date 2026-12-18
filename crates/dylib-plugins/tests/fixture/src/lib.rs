use abner_processor_api::*;

abner_processor_api::export_plugin!(factories);

fn factories() -> Vec<Box<dyn Factory>> {
    vec![Box::new(Fixture)]
}

struct Fixture;
struct Echo([usize; 2], Cancellation);
impl Session for Echo {
    fn process(&mut self, mut input: Frame) -> Result<Vec<Frame>> {
        if input.pts < 0 {
            panic!("negative pts {}", input.pts);
        }
        input.pixels.iter_mut().for_each(|p| *p = p.saturating_add(1));
        Ok(vec![input])
    }
    fn finish(&mut self) -> Result<Vec<Frame>> {
        Ok(vec![])
    }
    fn output_dimensions(&self) -> [usize; 2] {
        self.0
    }
    fn cancellation(&self) -> Cancellation {
        self.1.clone()
    }
    fn progress(&self) -> Progress {
        Progress::default()
    }
}
impl Factory for Fixture {
    fn descriptor(&self) -> Descriptor {
        Descriptor {
            id: option_env!("FIXTURE_ID").unwrap_or("fixture.echo").into(),
            name: "Echo".into(),
            settings_schema: serde_json::json!({}),
            presets: vec![],
        }
    }
    fn description(&self) -> &str {
        "adds one to every sample"
    }
    fn create(&self, w: usize, h: usize, _: &serde_json::Value) -> Result<Box<dyn Session>> {
        Ok(Box::new(Echo([w, h], Cancellation::default())))
    }
}
