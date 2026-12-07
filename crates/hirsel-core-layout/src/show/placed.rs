use super::{Case, Hint, Node, Part, Show};
use crate::{
    Body, Field, FieldTy, Handle, Layout, PhysicalLayout, RecipeRow, Repr, Row, Scalar, TypeRef,
};
use std::collections::HashMap;

impl Show {
    /// An unwrap of `None` has a payloadless diagnostic.
    pub fn none() -> Self {
        Self {
            nodes: vec![Node::Text("None".into())],
            root: 0,
            offset: 0,
        }
    }

    /// A failed `assert(l OP r)`'s operand of type `ty`, at the address the run passes.
    pub fn operand(
        shapes: &[Row],
        recipes: &[RecipeRow],
        ty: &FieldTy,
        physical: PhysicalLayout,
    ) -> Self {
        let mut placed = Placed {
            shapes,
            recipes,
            physical,
            nodes: Vec::new(),
            rows: HashMap::new(),
        };
        let root = placed.field(ty, &Hint::Layout);
        Self {
            nodes: placed.nodes,
            root,
            offset: 0,
        }
    }

    /// A layout-specific description of the error inside an unwrap operand.
    pub fn unwrap_error(
        shapes: &[Row],
        recipes: &[RecipeRow],
        result: TypeRef,
        physical: PhysicalLayout,
    ) -> Self {
        let shape = &shapes[result.index()];
        let (Body::Variant(cases), Layout::Fixed(layout)) =
            (&shape.body, &recipes[result.index()].layout)
        else {
            unreachable!("unwrap takes a fixed Result")
        };
        let field = &cases[1].fields[0];
        let hint = shape
            .presentation
            .fields
            .get(cases[0].fields.len())
            .unwrap_or(&Hint::Layout);
        let mut placed = Placed {
            shapes,
            recipes,
            physical,
            nodes: Vec::new(),
            rows: HashMap::new(),
        };
        let item = placed.field(&field.ty, hint);
        let root = placed.add(Node::Variant {
            tag: layout.tag,
            cases: vec![
                Case {
                    name: "Ok".into(),
                    parens: false,
                    parts: vec![],
                },
                Case {
                    name: String::new(),
                    parens: false,
                    parts: vec![Part {
                        label: None,
                        offset: layout.offsets[1][0],
                        node: item,
                    }],
                },
            ],
        });
        Self {
            nodes: placed.nodes,
            root,
            offset: 0,
        }
    }
}

struct Placed<'a> {
    shapes: &'a [Row],
    recipes: &'a [RecipeRow],
    physical: PhysicalLayout,
    nodes: Vec<Node>,
    rows: HashMap<TypeRef, u32>,
}

impl Placed<'_> {
    fn add(&mut self, node: Node) -> u32 {
        let id = self.nodes.len() as u32;
        self.nodes.push(node);
        id
    }

    fn field(&mut self, ty: &FieldTy, hint: &Hint) -> u32 {
        if let Hint::Fixed(text) = hint {
            return self.add(Node::Text(text.clone()));
        }
        let stride = |element| {
            self.physical
                .held_size(self.shapes, self.recipes, Repr::Own, element)
                .0
        };
        let node = match ty {
            FieldTy::Scalar(scalar) => Node::Scalar(*scalar),
            FieldTy::Vector(vector) => Node::Array {
                element: self.add(Node::Scalar(vector.lane())),
                stride: vector.lane().size(),
                count: vector.lanes(),
            },
            FieldTy::Inline(row) => return self.row(*row),
            FieldTy::Box(row) => Node::Boxed(self.row(*row)),
            FieldTy::View(inner) => return self.field(inner, hint),
            FieldTy::Seq(inner)
                if *hint == Hint::String && **inner == FieldTy::Scalar(Scalar::U8) =>
            {
                Node::Str
            }
            FieldTy::Seq(inner) => {
                let stride = stride(inner);
                Node::List {
                    element: self.field(inner, hint.element_hint()),
                    stride,
                }
            }
            FieldTy::Array(inner, count) => {
                let stride = stride(inner);
                Node::Array {
                    element: self.field(inner, hint.element_hint()),
                    stride,
                    count: *count,
                }
            }
            FieldTy::Locator(inner) if **inner == FieldTy::Text => Node::Located,
            FieldTy::Handle(Handle::Secret) => Node::Text("[secret]".into()),
            FieldTy::Fn(_) | FieldTy::OwnFn(_) => Node::Text("<fn>".into()),
            _ => Node::Text("<value>".into()),
        };
        self.add(node)
    }

    fn row(&mut self, row: TypeRef) -> u32 {
        if let Some(&id) = self.rows.get(&row) {
            return id;
        }
        let shape = &self.shapes[row.index()];
        if let Hint::Fixed(text) = &shape.presentation.value {
            return self.add(Node::Text(text.clone()));
        }
        let name = shape.name.split('[').next().unwrap_or(&shape.name);
        let name = name.rsplit('/').next().unwrap_or(name);
        let Layout::Fixed(layout) = &self.recipes[row.index()].layout else {
            return self.add(Node::Text(format!("<{name}>")));
        };
        if matches!(shape.repr, Repr::Resource | Repr::Region) {
            return self.add(Node::Text(format!("<{name}>")));
        }
        let id = self.add(Node::Text(String::new()));
        self.rows.insert(row, id);
        if let Some(held) = &shape.held {
            let target = self.field(held, &shape.presentation.value);
            self.nodes[id as usize] = self.nodes[target as usize].clone();
            return id;
        }
        let mut hints = shape.presentation.fields.iter();
        let node = match &shape.body {
            Body::Record(fields) => Node::Record {
                name: if shape.name.starts_with('(') {
                    String::new()
                } else {
                    name.into()
                },
                parts: self.parts(
                    fields,
                    layout.offsets.first().map_or(&[], Vec::as_slice),
                    &mut hints,
                ),
            },
            Body::Variant(cases) => Node::Variant {
                tag: layout.tag,
                cases: cases
                    .iter()
                    .zip(&layout.offsets)
                    .map(|(case, offsets)| Case {
                        name: case.name.clone(),
                        parens: false,
                        parts: self.parts(&case.fields, offsets, &mut hints),
                    })
                    .collect(),
            },
        };
        self.nodes[id as usize] = node;
        id
    }

    fn parts<'a>(
        &mut self,
        fields: &[Field],
        offsets: &[u64],
        hints: &mut impl Iterator<Item = &'a Hint>,
    ) -> Vec<Part> {
        fields
            .iter()
            .zip(offsets)
            .map(|(field, &offset)| Part {
                label: (!field.name.starts_with(|c: char| c.is_ascii_digit()))
                    .then(|| field.name.clone()),
                offset,
                node: self.field(&field.ty, hints.next().unwrap_or(&Hint::Layout)),
            })
            .collect()
    }
}
