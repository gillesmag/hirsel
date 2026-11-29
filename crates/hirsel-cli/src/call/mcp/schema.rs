use super::*;

pub(super) fn input(schema: &Schema) -> Result<Value, Error> {
    let definitions = schema.definitions();
    let root = schema.root();
    let mut input = if root == &json!([0]) {
        object(Map::new())
    } else if let Some(fields) = record_fields(schema) {
        record(fields.into_iter())?
    } else {
        object(Map::from_iter([("arg".into(), node(root)?)]))
    };
    let mut defs = Map::new();
    for (id, ty) in definitions.iter().enumerate() {
        let body = &ty["body"];
        let value = match ty["kind"].as_u64() {
            Some(0) => record(body.as_array().ok_or("invalid codec record")?.iter())?,
            Some(1) => {
                let variants = body.as_array().ok_or("invalid codec variants")?;
                let options = variants
                    .iter()
                    .filter(|v| v["removed"] == false)
                    .map(|v| {
                        let tag = v["name"].as_str().ok_or("invalid codec tag")?;
                        let fields = v["fields"].as_array().ok_or("invalid codec payload")?;
                        let fields = fields
                            .iter()
                            .filter(|f| f["removed"] == false)
                            .map(|f| node(&f["type"]))
                            .collect::<Result<Vec<_>, _>>()?;
                        Ok(tagged_schema(tag, fields))
                    })
                    .collect::<Result<Vec<_>, Error>>()?;
                alternatives(options)
            }
            Some(2) => node(body)?,
            _ => return Err("invalid codec definition".into()),
        };
        defs.insert(id.to_string(), value);
    }
    if !defs.is_empty() {
        input["$defs"] = Value::Object(defs);
    }
    Ok(input)
}

pub(super) fn arguments(schema: &Schema, arguments: Value) -> Result<Vec<u8>, Error> {
    let mut object = match arguments {
        Value::Object(map) => map,
        _ => return Err("tool arguments must be an object".into()),
    };
    let value = if schema.root() == &json!([0]) && object.is_empty() {
        Value::Null
    } else if record_fields(schema).is_some() {
        Value::Object(object)
    } else if object.len() == 1 {
        object.remove("arg").ok_or("expected tool argument `arg`")?
    } else {
        return Err("expected the entry's exact argument fields".into());
    };
    Ok(encode(schema, &value)?)
}

fn record<'a>(fields: impl Iterator<Item = &'a Value>) -> Result<Value, Error> {
    let mut properties = Map::new();
    for field in fields.filter(|field| field["removed"] == false) {
        let name = field["name"].as_str().ok_or("invalid codec field")?;
        properties.insert(name.into(), node(&field["type"])?);
    }
    Ok(object(properties))
}

fn object(properties: Map<String, Value>) -> Value {
    let required = properties.keys().collect::<Vec<_>>();
    json!({"type": "object", "properties": properties, "required": required,
        "additionalProperties": false})
}

fn tuple(parts: Vec<Value>) -> Value {
    json!({"type": "array", "minItems": parts.len(), "maxItems": parts.len(),
        "prefixItems": parts, "items": false})
}

fn tagged_schema(tag: &str, mut fields: Vec<Value>) -> Value {
    let mut props = Map::from_iter([("tag".into(), json!({"const": tag}))]);
    match fields.len() {
        0 => {}
        1 => {
            props.insert("value".into(), fields.pop().unwrap());
        }
        _ => {
            props.insert("values".into(), tuple(fields));
        }
    }
    object(props)
}

fn alternatives(options: Vec<Value>) -> Value {
    if options.is_empty() {
        json!({"not": {}})
    } else {
        json!({"oneOf": options})
    }
}

fn node(t: &Value) -> Result<Value, Error> {
    Ok(match t[0].as_u64().ok_or("invalid codec type")? {
        0 => json!({"type": "null"}),
        1 => json!({"type": "boolean"}),
        2 => json!({"type": "string", "minLength": 1, "maxLength": 1}),
        op @ 3..=10 => {
            let (min, max) = int_range(op);
            let minimum = Number::from_i128(min).ok_or("invalid codec integer range")?;
            let maximum = Number::from_i128(max).ok_or("invalid codec integer range")?;
            json!({"type": "integer", "minimum": minimum, "maximum": maximum})
        }
        11 | 12 => json!({"oneOf": [{"type": "number"}, {"enum": ["NaN", "inf", "-inf"]}]}),
        13 => json!({"type": "string"}),
        14 if t[1] == json!([3]) => json!({"type": "string", "pattern": "^(?:[0-9a-fA-F]{2})*$"}),
        14 => json!({"type": "array", "items": node(&t[1])?}),
        15 => json!({"type": "array", "items": tuple(vec![node(&t[1])?, node(&t[2])?])}),
        16 => alternatives(vec![
            tagged_schema("None", vec![]),
            tagged_schema("Some", vec![node(&t[1])?]),
        ]),
        17 => alternatives(vec![
            tagged_schema("Ok", vec![node(&t[1])?]),
            tagged_schema("Error", vec![node(&t[2])?]),
        ]),
        18 => tuple(
            t[1].as_array()
                .ok_or("invalid codec tuple")?
                .iter()
                .map(node)
                .collect::<Result<_, _>>()?,
        ),
        19 => {
            json!({"$ref": format!("#/$defs/{}", t[1].as_u64().ok_or("invalid codec reference")?)})
        }
        20 => json!({"not": {}}),
        21 => object(Map::from_iter([("value".into(), node(&t[1])?)])),
        _ => return Err("unsupported codec type".into()),
    })
}
