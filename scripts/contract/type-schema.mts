import ts from 'typescript';

export type JsonSchema = Record<string, unknown>;

/**
 * Converts checker types to JSON Schema 2020-12 for what JSON.stringify produces from a value of
 * that type: undefined members drop out, Date becomes a string, functions are not data. Named
 * interfaces and aliases become $defs entries so recursive types and shared shapes stay readable.
 * Objects allow extra properties: the contract lets a kernel add fields without breaking clients.
 */
export class TypeSchemas {
  readonly defs: Record<string, JsonSchema> = {};
  private readonly names = new Map<ts.Type, string>();
  private readonly taken = new Set<string>();
  /** Places where the type gave no information (any / unknown), for the README's weak-spot list. */
  readonly opaque = new Set<string>();

  private readonly checker: ts.TypeChecker;
  private readonly refPrefix: string;

  constructor(checker: ts.TypeChecker, refPrefix: string) {
    this.checker = checker;
    this.refPrefix = refPrefix;
  }

  schema(type: ts.Type, where: string): JsonSchema {
    return this.convert(type, where, 0);
  }

  private convert(type: ts.Type, where: string, depth: number): JsonSchema {
    if (depth > 40) throw new Error('type nesting too deep at ' + where);
    const f = type.flags;
    if (f & (ts.TypeFlags.Any | ts.TypeFlags.Unknown)) {
      this.opaque.add(where);
      return {};
    }
    if (f & ts.TypeFlags.Never) return { not: {} };
    if (f & ts.TypeFlags.Null) return { type: 'null' };
    if (f & ts.TypeFlags.StringLiteral) return { const: (type as ts.StringLiteralType).value };
    if (f & ts.TypeFlags.NumberLiteral) return { const: (type as ts.NumberLiteralType).value };
    if (f & ts.TypeFlags.BooleanLiteral) return { const: (type as ts.IntrinsicType & { intrinsicName: string }).intrinsicName === 'true' };
    if (f & (ts.TypeFlags.String | ts.TypeFlags.TemplateLiteral)) return { type: 'string' };
    if (f & ts.TypeFlags.Number) return { type: 'number' };
    if (f & ts.TypeFlags.Boolean) return { type: 'boolean' };
    if (f & ts.TypeFlags.EnumLiteral && type.isUnion()) return this.union(type.types, where, depth);
    if (type.isUnion()) return this.union(type.types, where, depth);

    const named = this.nameFor(type);
    if (named) {
      if (!this.names.has(type)) {
        const name = this.claim(named);
        this.names.set(type, name);
        this.defs[name] = {};
        this.defs[name] = this.structure(type, where + ' > ' + name, depth + 1);
      }
      return { $ref: this.refPrefix + this.names.get(type) };
    }
    return this.structure(type, where, depth + 1);
  }

  private union(members: readonly ts.Type[], where: string, depth: number): JsonSchema {
    const kept = members.filter(t => !(t.flags & (ts.TypeFlags.Undefined | ts.TypeFlags.Void)));
    const bools = kept.filter(t => t.flags & ts.TypeFlags.BooleanLiteral);
    const rest = kept.filter(t => !(t.flags & ts.TypeFlags.BooleanLiteral));
    const parts: JsonSchema[] = [];
    if (bools.length === 2) parts.push({ type: 'boolean' });
    else for (const b of bools) parts.push(this.convert(b, where, depth + 1));
    const literals = rest.filter(t => t.flags & (ts.TypeFlags.StringLiteral | ts.TypeFlags.NumberLiteral));
    if (literals.length > 1) {
      parts.push({ enum: literals.map(t => (t as ts.LiteralType).value) });
    } else {
      for (const t of literals) parts.push(this.convert(t, where, depth + 1));
    }
    for (const t of rest) if (!literals.includes(t)) parts.push(this.convert(t, where, depth + 1));
    if (parts.some(p => Object.keys(p).length === 0)) return {};
    if (parts.length === 1) return parts[0];
    return { anyOf: parts };
  }

  private nameFor(type: ts.Type): string | undefined {
    if (this.checker.isArrayType(type) || this.checker.isTupleType(type)) return undefined;
    const alias = type.aliasSymbol;
    if (alias && !type.aliasTypeArguments?.length && isOwnDeclaration(alias)) return alias.getName();
    const symbol = type.getSymbol();
    if (!symbol || !(symbol.flags & (ts.SymbolFlags.Interface | ts.SymbolFlags.Class))) return undefined;
    if ((type as ts.TypeReference).typeArguments?.length) return undefined;
    if (!isOwnDeclaration(symbol)) return undefined;
    return symbol.getName();
  }

  private claim(name: string): string {
    let candidate = name;
    for (let i = 2; this.taken.has(candidate); i++) candidate = name + '_' + i;
    this.taken.add(candidate);
    return candidate;
  }

  private structure(type: ts.Type, where: string, depth: number): JsonSchema {
    const checker = this.checker;
    const symbolName = type.getSymbol()?.getName();
    if (symbolName === 'Date' && !isOwnDeclaration(type.getSymbol()!)) return { type: 'string' };
    if (checker.isArrayType(type)) {
      const [item] = checker.getTypeArguments(type as ts.TypeReference);
      return { type: 'array', items: this.convert(item, where + '[]', depth) };
    }
    if (checker.isTupleType(type)) {
      const items = checker.getTypeArguments(type as ts.TypeReference).map((t, i) => this.convert(t, where + '[' + i + ']', depth));
      return { type: 'array', prefixItems: items, minItems: items.length, maxItems: items.length };
    }
    if (type.getCallSignatures().length && !checker.getPropertiesOfType(type).length) {
      throw new Error('function type is not JSON data at ' + where);
    }
    const out: JsonSchema = { type: 'object' };
    const properties: Record<string, JsonSchema> = {};
    const required: string[] = [];
    for (const prop of checker.getPropertiesOfType(type)) {
      const declaration = prop.valueDeclaration ?? prop.declarations?.[0];
      const propType = declaration ? checker.getTypeOfSymbolAtLocation(prop, declaration) : checker.getTypeOfSymbol(prop);
      if (propType.getCallSignatures().length && !(propType.flags & ts.TypeFlags.Union)) continue;
      const name = prop.getName();
      properties[name] = this.convert(propType, where + '.' + name, depth);
      const optional = (prop.flags & ts.SymbolFlags.Optional) !== 0 ||
        (propType.isUnion() && propType.types.some(t => t.flags & (ts.TypeFlags.Undefined | ts.TypeFlags.Void))) ||
        (propType.flags & ts.TypeFlags.Undefined) !== 0;
      if (!optional) required.push(name);
    }
    if (Object.keys(properties).length) out.properties = properties;
    if (required.length) out.required = required;
    const index = checker.getIndexInfosOfType(type).find(i => i.keyType.flags & (ts.TypeFlags.String | ts.TypeFlags.Number));
    if (index) out.additionalProperties = this.convert(index.type, where + '[key]', depth);
    return out;
  }
}

/** True for types declared in this repository rather than in TypeScript's or a dependency's .d.ts files. */
function isOwnDeclaration(symbol: ts.Symbol): boolean {
  const file = symbol.declarations?.[0]?.getSourceFile().fileName ?? '';
  return !file.includes('/node_modules/') && !file.endsWith('.d.ts');
}
