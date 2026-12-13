use super::{Child, ChildSupervisor, HostCommand, Image, Launch, Mode, Order, Relay};
use crate::launcher::pack_host::Stage;

impl ChildSupervisor {
    pub(in crate::launcher) fn relay_packed(
        &mut self,
        child: &Child,
        command: &HostCommand,
        image: Option<&Image>,
    ) -> Result<(), String> {
        let pack = self.pack_for_child(child).ok_or("the pack host was lost")?;
        let (order, cold) = match (command, image) {
            (
                HostCommand::Stage {
                    activation,
                    generation,
                    ..
                },
                Some(image),
            ) => {
                let packed = image
                    .place()
                    .ok_or("the staged release serves in a dedicated process")?;
                if *generation != [0; 32]
                    && pack
                        .launches
                        .get(child)
                        .is_none_or(|head| head.generation != *generation)
                {
                    drop(crate::launcher::assets::open_tree(
                        &pack.config.protected.state,
                        generation,
                    )?);
                }
                let order = Order::Stage(Box::new(Stage {
                    generation: *generation,
                    child: child.clone(),
                    code: packed.code.clone(),
                    root: packed.root,
                    decoded_bytes: packed.decoded_bytes,
                    module: packed.module.clone(),
                    digest: image.digest,
                    n_place: image.n_place,
                }));
                (
                    order,
                    pack.launches
                        .get(child)
                        .filter(|_| pack.config.dev_workdir.is_none())
                        .map(|head| cold_launch(head, *activation, *generation, image)),
                )
            }
            (HostCommand::Published, None) => (Order::Publish(child.clone()), None),
            _ => return Err("invalid packed replacement command".into()),
        };
        let running = pack.running.as_mut().ok_or("the pack host was lost")?;
        if let Err(error) = running.order(&order, vec![]) {
            return Err(format!("the pack host was lost: {error}"));
        }
        pack.relays.push_back(Relay {
            child: child.clone(),
            command: command.clone(),
            cold,
        });
        Ok(())
    }
}

fn cold_launch(head: &Launch, activation: u64, generation: [u8; 32], image: &Image) -> Launch {
    let mut launch = head.clone();
    launch.generation = generation;
    launch.assembly = image.assembly.to_vec();
    if let Mode::Serving(_, serve) = &mut launch.mode {
        serve.activation = activation;
        serve.recipe = image.recipe;
    }
    launch
}
