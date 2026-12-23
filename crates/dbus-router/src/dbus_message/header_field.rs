use serde::ser::{SerializeSeq, SerializeStruct, SerializeTuple};
use serde::{Serialize, Serializer};

use zbus::wire::{OwnedVariant, Signature, Type};

// zvariant normally serializes Signature::Structure with parentheses.
// For a D-Bus SIGNATURE value used as the message body signature,
// zbus serializes it without those parentheses.
#[derive(Type)]
#[zbus(signature = "v")]
struct SignatureSerializer<'a>(&'a Signature);

impl Serialize for SignatureSerializer<'_> {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let mut structure = serializer.serialize_struct("Variant", 2)?;

        structure.serialize_field("signature", &Signature::Signature)?;

        let signature = self.0.to_string_no_parens();
        structure.serialize_field("value", &signature)?;

        structure.end()
    }
}

// A single D-Bus header field: (byte, variant).
struct HeaderField<'a> {
    code: u8,
    value: &'a OwnedVariant,
}

impl Serialize for HeaderField<'_> {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let mut tuple = serializer.serialize_tuple(2)?;

        tuple.serialize_element(&self.code)?;

        if self.code == 8 {
            // Field 8 is the D-Bus SIGNATURE field.
            let signature: Signature = self
                .value
                .try_clone()
                .map_err(serde::ser::Error::custom)?
                .try_into()
                .map_err(serde::ser::Error::custom)?;

            tuple.serialize_element(&SignatureSerializer(&signature))?;
        } else {
            // All other fields use their normal variant encoding.
            tuple.serialize_element(self.value)?;
        }

        tuple.end()
    }
}

// Header fields array: a(yv).
#[derive(Type)]
#[zbus(signature = "a(yv)")]
pub struct HeaderFieldsArray<'a>(&'a [(u8, OwnedVariant)]);

impl <'a> HeaderFieldsArray<'a> {
    pub fn new(fields: &'a Vec<(u8, OwnedVariant)>) -> Self {
        Self(fields)
    }
}

impl Serialize for HeaderFieldsArray<'_> {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let mut sequence = serializer.serialize_seq(Some(self.0.len()))?;

        for (code, value) in self.0 {
            sequence.serialize_element(&HeaderField {
                code: *code,
                value,
            })?;
        }

        sequence.end()
    }
}
